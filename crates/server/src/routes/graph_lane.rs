//! `GET /v1/memory/{topic}/graph-lane?q=&k=&exclude_keys=` — spec-24: the
//! graph-RAG retrieval lane.
//!
//! Compiled only with the `entity-graph` feature. This is a SEPARATE
//! surface from `search.rs`: it calls nothing `search`/`retrieve_semantic`
//! also calls, and returning items from it can never change what
//! `/v1/memory/{topic}/search` returns (R2). See
//! `agent_memory_core::graph_retrieval`'s module doc for why that is a
//! structural property, not a tuning choice — the same reasoning
//! `graph_context.rs` already documents for the entity-context route this
//! one sits alongside.
//!
//! `:topic` is accepted but not used: the entity graph has no per-topic
//! scope (it is built from the whole corpus), matching `graph_context.rs`'s
//! own contract.
//!
//! ## `exclude_keys` — the R3 dedup mechanism
//!
//! A caller that wants to show base search results and this lane's results
//! together, with no duplicate key, calls `/search` first, then calls this
//! route with `exclude_keys` set to the base results' keys (comma-separated).
//! Those keys are filtered out of the lane's own ranked list BEFORE
//! truncating to `k`, so the caller can safely concatenate the two response
//! lists. This is the only dedup mechanism this route offers, deliberately:
//! it keeps the base `/search` route completely untouched (R2) while still
//! letting a caller merge without duplicates (R3).

use axum::Json;
use axum::extract::{Path, Query, State};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

use agent_memory_core::graph_retrieval::LaneConfig;

use crate::error::ApiError;
use crate::state::AppState;

/// Query parameters for `GET /v1/memory/{topic}/graph-lane`.
#[derive(Debug, Deserialize)]
pub struct GraphLaneQuery {
    /// The query to match against entity names/descriptions (same matching
    /// `graph-context` uses — see `agent_memory_core::entity_reader`).
    pub q: String,
    /// Maximum items to return. Defaults to [`DEFAULT_K`] when omitted.
    pub k: Option<usize>,
    /// Comma-separated keys to exclude from the result, before truncating
    /// to `k` — see this module's doc comment.
    pub exclude_keys: Option<String>,
    /// spec-26: number of hops to traverse. Defaults to
    /// [`agent_memory_core::graph_retrieval::DEFAULT_HOPS`] (today's
    /// behaviour) when omitted. `hops` outside `1..=3` is a 400, never
    /// silently clamped.
    pub hops: Option<u8>,
    /// spec-27: also match relations by their own text and surface the items
    /// they cite. Defaults to
    /// [`agent_memory_core::graph_retrieval::DEFAULT_RELATION_TARGETS`] when
    /// omitted.
    pub relations: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct GraphLaneItemOut {
    #[serde(flatten)]
    pub item: agent_memory_core::MemoryItem,
    /// Names of the matched entities whose `.items` referenced this key —
    /// the R3 "label" requirement, so a caller can see WHY this item was
    /// surfaced.
    pub matched_entities: Vec<String>,
    pub entity_count: usize,
    /// spec-26: the minimum hop at which this item was reached.
    pub hop: u8,
    /// spec-26: distinct seed entities from which this item is reachable
    /// within `hops`.
    pub seed_count: usize,
    /// spec-26: entity display names from one seed to the entity whose
    /// `.items` held this key.
    pub path: Vec<String>,
    /// spec-27: `"{source} -> {target}: {description}"` for each matched
    /// relation citing this item. Empty when relations are off.
    pub via_relations: Vec<String>,
    /// spec-27: `via_relations.len()`.
    pub relation_count: usize,
}

/// spec-27: one relation matched by its own text. `strength` is deliberately
/// absent — it is a saturated extraction value, not a confidence.
#[derive(Debug, Serialize)]
pub struct MatchedRelationOut {
    pub source: String,
    pub target: String,
    pub description: String,
    pub matched_terms: Vec<String>,
    /// How many items provide this relation.
    pub evidence_items: usize,
}

/// Response body. `lane` is `"ok"` when at least one item was returned,
/// `"empty"` otherwise — the same distinguishable-empty-vs-404 pattern
/// `graph_context.rs` uses (T3.3: report an empty lane rather than
/// fabricating results).
#[derive(Debug, Serialize)]
pub struct GraphLaneResponse {
    pub query: String,
    pub lane: &'static str,
    pub items: Vec<GraphLaneItemOut>,
    /// spec-27: relations matched by their own text; empty when off.
    pub relations: Vec<MatchedRelationOut>,
    /// spec-26: every traversal counter, so a caller can see what the
    /// hop-bounded caps did.
    pub stats: agent_memory_core::graph_retrieval::LaneStats,
}

const DEFAULT_K: usize = 10;

/// Handler for `GET /v1/memory/{topic}/graph-lane`.
pub async fn graph_lane(
    State(state): State<AppState>,
    Path(_topic): Path<String>,
    Query(params): Query<GraphLaneQuery>,
) -> Result<Json<GraphLaneResponse>, ApiError> {
    if !state.entity_graph_enabled {
        return Err(ApiError::EntityGraphDisabled);
    }

    let k = crate::routes::bounded_k("k", params.k, DEFAULT_K)?;
    let exclude: HashSet<String> = params
        .exclude_keys
        .as_deref()
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    // `hops` out of 1..=3 is a 400, the contract the surface already pinned
    // (`multihop_hops_out_of_range_is_400`) and the one the MCP tool enforces.
    let hops = params
        .hops
        .unwrap_or(agent_memory_core::graph_retrieval::DEFAULT_HOPS);
    if !(1..=3).contains(&hops) {
        return Err(crate::error::ApiError::BadRequest(format!(
            "hops must be 1..=3, got {hops}"
        )));
    }
    let lane = LaneConfig {
        hops,
        relation_targets: params
            .relations
            .unwrap_or(agent_memory_core::graph_retrieval::DEFAULT_RELATION_TARGETS),
        ..LaneConfig::default()
    };

    // Over-fetch before filtering `exclude`, so excluding base-result keys
    // does not shrink the final count below `k` when a replacement
    // candidate exists further down the lane's own ranking.
    let fetch_k = k + exclude.len();
    let outcome = state
        .memory
        .graph_lane_retrieve_with(&params.q, fetch_k, lane)
        .await?;

    let items: Vec<GraphLaneItemOut> = outcome
        .items
        .into_iter()
        .filter(|r| !exclude.contains(&r.item.key))
        .take(k)
        .map(|r| GraphLaneItemOut {
            item: r.item,
            matched_entities: r.matched_entities,
            entity_count: r.entity_count,
            hop: r.hop,
            seed_count: r.seed_count,
            path: r.path,
            via_relations: r.via_relations,
            relation_count: r.relation_count,
        })
        .collect();
    let relations: Vec<MatchedRelationOut> = outcome
        .relations
        .into_iter()
        .map(|m| MatchedRelationOut {
            source: m.source,
            target: m.target,
            description: m.description,
            matched_terms: m.matched_terms,
            evidence_items: m.evidence_items.len(),
        })
        .collect();

    let lane_label = if items.is_empty() { "empty" } else { "ok" };

    Ok(Json(GraphLaneResponse {
        query: params.q,
        lane: lane_label,
        items,
        relations,
        stats: outcome.stats,
    }))
}
