//! `GET /v1/memory/{topic}/catalog` — list catalog entries for a topic.

use axum::extract::{Path, State};
use axum::Json;
use serde::Serialize;

use agent_memory_core::types::CatalogEntry;

use crate::error::ApiError;
use crate::state::AppState;

/// Response body for `GET /v1/memory/{topic}/catalog`.
#[derive(Debug, Serialize)]
pub struct CatalogResponse {
    /// Array of catalog entries (summary metadata) for all items
    /// accessible to the specified topic (topic-scoped, global, and shared).
    pub entries: Vec<CatalogEntry>,
}

/// Handler for `GET /v1/memory/{topic}/catalog`.
///
/// Returns all catalog entries for items visible to `topic`:
/// - Topic-scoped items (metadata.topic == topic AND scope is Topic(topic))
/// - Global items (scope is Global)
/// - Shared items (scope is Shared and topic is in the list)
///
/// Each entry includes: key, title, insight_type, tags (non-type tags),
/// importance, and timestamp. Sorted by importance descending.
pub async fn catalog(
    State(state): State<AppState>,
    Path(topic): Path<String>,
) -> Result<Json<CatalogResponse>, ApiError> {
    let entries = state.memory.catalog(&topic).await?;
    Ok(Json(CatalogResponse { entries }))
}
