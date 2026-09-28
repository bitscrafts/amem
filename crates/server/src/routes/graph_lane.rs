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

    let k = params.k.unwrap_or(DEFAULT_K);
    let exclude: HashSet<String> = params
        .exclude_keys
        .as_deref()
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();

    // Over-fetch before filtering `exclude`, so excluding base-result keys
    // does not shrink the final count below `k` when a replacement
    // candidate exists further down the lane's own ranking.
    let fetch_k = k + exclude.len();
    let retrieved = state.memory.graph_lane_retrieve(&params.q, fetch_k).await?;

    let items: Vec<GraphLaneItemOut> = retrieved
        .into_iter()
        .filter(|r| !exclude.contains(&r.item.key))
        .take(k)
        .map(|r| GraphLaneItemOut {
            item: r.item,
            matched_entities: r.matched_entities,
            entity_count: r.entity_count,
        })
        .collect();

    let lane = if items.is_empty() { "empty" } else { "ok" };

    Ok(Json(GraphLaneResponse {
        query: params.q,
        lane,
        items,
    }))
}
