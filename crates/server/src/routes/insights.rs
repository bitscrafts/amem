//! `POST /v1/memory/{topic}/insights` — store a new memory item.

use axum::Json;
use axum::extract::{Path, State};
use serde::{Deserialize, Serialize};

use agent_memory_core::MemoryScope;

use crate::error::ApiError;
use crate::state::AppState;

/// Request body for `POST /v1/memory/{topic}/insights`.
///
/// Matches `PLAN.md`'s "REST API" JSON shape: `{key, content, tags,
/// related_topics, scope:{type,topics?}, importance}`. `topic` itself is
/// **not** part of this body — it comes from the `{topic}` path segment
/// and is threaded into `agent_memory_core::Metadata::topic` by the
/// handler below.
#[derive(Debug, Deserialize)]
pub struct StoreInsightRequest {
    /// Unique item key (primary key in the `ITEMS` redb table).
    pub key: String,
    /// Insight text to embed, full-text-index, and store.
    pub content: String,
    /// Free-form tags — see `agent_memory_core::Metadata::tags`.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Other topics this insight is known to be relevant to — see
    /// `agent_memory_core::Metadata::related_topics`.
    #[serde(default)]
    pub related_topics: Vec<String>,
    /// Visibility scope — see `agent_memory_core::MemoryScope`'s custom
    /// JSON shape doc comment (`{"type": "topic"|"global"|"shared", ...}`).
    pub scope: MemoryScope,
    /// Importance score in `[0.0, 1.0]`. Defaults to `0.5` (matching
    /// `agent_memory_core::Metadata::importance`'s documented default)
    /// when omitted from the request body.
    #[serde(default = "default_importance")]
    pub importance: f32,
    /// Optional insight type (e.g., "paper", "finding", "benchmark").
    /// When present, automatically injects a `type:{insight_type}` tag
    /// into the tags list (deduplicated). See `agent_memory_core::types::type_tag`.
    #[serde(default)]
    pub insight_type: Option<String>,
}

fn default_importance() -> f32 {
    0.5
}

/// Response body for `POST /v1/memory/{topic}/insights`.
#[derive(Debug, Serialize)]
pub struct StoreInsightResponse {
    /// Echoes the stored item's key back to the caller.
    pub key: String,
}

/// Handler for `POST /v1/memory/{topic}/insights`.
///
/// Builds an `agent_memory_core::Metadata` from `topic` (path segment)
/// plus `body` (everything else, with `timestamp` set to "now").
///
/// If `body.insight_type` is present, injects a `type:{insight_type}` tag
/// into the metadata tags list (deduplicated).
/// Then delegates to `agent_memory_core::AgentMemory::store_insight`.
pub async fn store_insight(
    State(state): State<AppState>,
    Path(topic): Path<String>,
    Json(body): Json<StoreInsightRequest>,
) -> Result<Json<StoreInsightResponse>, ApiError> {
    use agent_memory_core::types::type_tag;
    use chrono::Utc;

    let mut tags = body.tags;

    // Inject type tag if insight_type is provided
    if let Some(insight_type) = &body.insight_type {
        let type_tag_str = type_tag(insight_type);
        if !tags.contains(&type_tag_str) {
            tags.push(type_tag_str);
        }
    }

    let metadata = agent_memory_core::Metadata {
        topic: topic.clone(),
        related_topics: body.related_topics,
        tags,
        scope: body.scope,
        timestamp: Utc::now(),
        importance: body.importance,
    };
    state
        .memory
        .store_insight(&body.key, &body.content, metadata)
        .await?;
    Ok(Json(StoreInsightResponse { key: body.key }))
}
