//! `GET /v1/memory/{topic}/related?q=&k=` — concept-graph expanded, cross-topic retrieval.
//!
//! NEED-014: the concept graph had exactly one reader (`AgentMemory::retrieve_related`) and no route reached
//! it, so the graph was maintained and read by nothing. This route is that reader: it extracts the query's
//! concepts, expands them one hop in the co-occurrence graph and runs the same hybrid fusion as search.

use axum::Json;
use axum::extract::{Path, Query, State};
use serde::Deserialize;

use crate::error::ApiError;
use crate::routes::search::{ScoredItem, SearchResponse};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct RelatedQuery {
    /// Free-text query whose concepts seed the graph expansion.
    pub q: String,
    /// Number of results to return (default 10).
    pub k: Option<usize>,
}

/// Handler for `GET /v1/memory/{topic}/related`.
pub async fn related(
    State(state): State<AppState>,
    Path(topic): Path<String>,
    Query(params): Query<RelatedQuery>,
) -> Result<Json<SearchResponse>, ApiError> {
    let results = state
        .memory
        .retrieve_related(
            &topic,
            &params.q,
            crate::routes::bounded_k("k", params.k, 10)?,
        )
        .await?;
    let scored: Vec<ScoredItem> = results
        .into_iter()
        .map(|(item, score)| ScoredItem { item, score })
        .collect();
    Ok(Json(SearchResponse { results: scored }))
}
