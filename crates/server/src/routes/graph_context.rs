//! `GET /v1/memory/{topic}/graph-context?q=&k=` — the entity-graph reader's
//! only caller (spec-12 R3).
//!
//! Compiled only with the `entity-graph` feature. Structurally outside
//! ranking: this route returns CONTEXT alongside retrieval, and calls
//! nothing that `search`/`retrieve_semantic`/`retrieve_related` also call
//! (see `agent_memory_core::entity_reader`'s module doc for why that is a
//! structural property, not a tuning choice — the lexical concept-graph lane
//! failed its harm gate by appending expansion terms to the BM25 query
//! itself).
//!
//! `:topic` IS used (DEF-003 closed 2026-12-14): the graph itself is still corpus-wide — an entity belongs to the
//! corpus, not to a topic — but the route applies the topic to the ANSWER, in one of two modes, both echoed in the
//! body: `scope=all` (default) ranks entities carrying an item under `:topic` first and keeps every entity, so the
//! injection hook's recall is unchanged; `scope=topic` returns only those entities and only the relations between
//! them. The counts `entities_in_scope` / `entities_total` are in every response, because a scope whose effect is not
//! reported cannot be judged.

use axum::Json;
use axum::extract::{Path, Query, State};
use serde::{Deserialize, Serialize};

use crate::error::ApiError;
use crate::state::AppState;

/// Query parameters for `GET /v1/memory/{topic}/graph-context`.
#[derive(Debug, Deserialize)]
pub struct GraphContextQuery {
    /// The query to match against entity names/descriptions.
    pub q: String,
    /// Maximum entities to return. Defaults to
    /// `agent_memory_core::entity_reader::ReaderConfig::default()`'s
    /// `max_entities` (12) when omitted.
    pub k: Option<usize>,
    /// How `:topic` is applied (DEF-003): `all` (default) keeps every entity and ranks the topic's first; `topic`
    /// returns only entities carrying an item under the topic. Any other value is refused rather than defaulted.
    pub scope: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct EntityOut {
    pub name: String,
    #[serde(rename = "type")]
    pub entity_type: String,
    pub description: String,
    pub matched_terms: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct RelationOut {
    pub source: String,
    pub target: String,
    pub description: String,
    pub strength: f64,
}

/// Response body. `graph` is `"ok"` when at least one entity matched,
/// `"empty"` otherwise — the two must be distinguishable from the flag-off
/// `404` (T3.3: report an empty graph rather than fabricating context).
#[derive(Debug, Serialize)]
pub struct GraphContextResponse {
    pub query: String,
    /// The `:topic` the caller asked for, echoed because it now changes the answer.
    pub topic: String,
    /// Which mode was applied (`all` or `topic`) — a response that does not say what it scoped cannot be audited.
    pub scope: &'static str,
    /// Entities carrying an item under `topic`, against the whole graph. `2/40` is a narrow topic; `40/40` means the
    /// topic does not discriminate and `scope=topic` would be theatre.
    pub entities_in_scope: usize,
    pub entities_total: usize,
    pub graph: &'static str,
    pub entities: Vec<EntityOut>,
    pub relations: Vec<RelationOut>,
    pub unmatched_terms: Vec<String>,
}

const DEFAULT_MAX_ENTITIES: usize = 12;

/// Handler for `GET /v1/memory/{topic}/graph-context`.
pub async fn graph_context(
    State(state): State<AppState>,
    Path(topic): Path<String>,
    Query(params): Query<GraphContextQuery>,
) -> Result<Json<GraphContextResponse>, ApiError> {
    if !state.entity_graph_enabled {
        return Err(ApiError::EntityGraphDisabled);
    }

    let mode = match agent_memory_core::entity_graph_nav::ScopeMode::parse(params.scope.as_deref())
    {
        Some(m) => m,
        None => {
            return Err(ApiError::BadRequest(format!(
                "scope must be `all` or `topic`, got {:?}",
                params.scope.as_deref().unwrap_or("")
            )));
        }
    };

    let k = crate::routes::bounded_k("k", params.k, DEFAULT_MAX_ENTITIES)?;
    let (in_scope, total) = state.memory.entity_graph_scope_counts(&topic, mode).await?;
    let ctx = state
        .memory
        .entity_graph_context(&params.q, k, &topic, mode)
        .await?;
    let graph = if ctx.entities.is_empty() {
        "empty"
    } else {
        "ok"
    };

    Ok(Json(GraphContextResponse {
        query: params.q,
        topic,
        scope: mode.as_str(),
        entities_in_scope: in_scope,
        entities_total: total,
        graph,
        entities: ctx
            .entities
            .into_iter()
            .map(|c| EntityOut {
                name: c.entity.name,
                entity_type: c.entity.entity_type,
                description: c.entity.description,
                matched_terms: c.matched_terms,
            })
            .collect(),
        relations: ctx
            .relations
            .into_iter()
            .map(|r| RelationOut {
                source: r.source,
                target: r.target,
                description: r.description,
                strength: r.strength,
            })
            .collect(),
        unmatched_terms: ctx.unmatched_terms,
    }))
}
