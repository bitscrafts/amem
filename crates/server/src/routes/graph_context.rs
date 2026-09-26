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
//! `:topic` is accepted but not used: the entity graph has no per-topic
//! scope (it is built from the whole corpus), matching the reader's own
//! contract of never touching the query or narrowing by caller state.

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
    pub graph: &'static str,
    pub entities: Vec<EntityOut>,
    pub relations: Vec<RelationOut>,
    pub unmatched_terms: Vec<String>,
}

const DEFAULT_MAX_ENTITIES: usize = 12;

/// Handler for `GET /v1/memory/{topic}/graph-context`.
pub async fn graph_context(
    State(state): State<AppState>,
    Path(_topic): Path<String>,
    Query(params): Query<GraphContextQuery>,
) -> Result<Json<GraphContextResponse>, ApiError> {
    if !state.entity_graph_enabled {
        return Err(ApiError::EntityGraphDisabled);
    }

    let k = params.k.unwrap_or(DEFAULT_MAX_ENTITIES);
    let ctx = state.memory.entity_graph_context(&params.q, k).await?;
    let graph = if ctx.entities.is_empty() {
        "empty"
    } else {
        "ok"
    };

    Ok(Json(GraphContextResponse {
        query: params.q,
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
