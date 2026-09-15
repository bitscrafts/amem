//! `POST /v1/memory/{topic}/upsert` — insert or enrich a memory item.

use axum::extract::{Path, State};
use axum::Json;
use serde::{Deserialize, Serialize};
use chrono::Utc;

use agent_memory_core::{MemoryItem, MemoryScope, Metadata};

use crate::error::ApiError;
use crate::state::AppState;

/// Request body for `POST /v1/memory/{topic}/upsert`.
///
/// Identical shape to [`crate::routes::insights::StoreInsightRequest`]:
/// key, content, tags, related_topics, scope, importance, and optional insight_type.
/// Topic comes from the path segment.
#[derive(Debug, Deserialize)]
pub struct UpsertInsightRequest {
    /// Unique item key.
    pub key: String,
    /// Insight content to embed and store.
    pub content: String,
    /// Free-form tags.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Related topics.
    #[serde(default)]
    pub related_topics: Vec<String>,
    /// Visibility scope.
    pub scope: MemoryScope,
    /// Importance score in [0.0, 1.0].
    #[serde(default = "default_importance")]
    pub importance: f32,
    /// Optional insight type. When present, injects `type:{value}` tag.
    #[serde(default)]
    pub insight_type: Option<String>,
}

fn default_importance() -> f32 {
    0.5
}

/// Response body for `POST /v1/memory/{topic}/upsert`.
#[derive(Debug, Serialize)]
pub struct UpsertInsightResponse {
    /// The item's key.
    pub key: String,
    /// Outcome: "created" (new item) or "enriched" (existing item merged).
    pub outcome: String,
}

/// Handler for `POST /v1/memory/{topic}/upsert`.
///
/// Accepts the same request body shape as store-insight, with the addition
/// of optional insight_type. Injects type tag if present, then builds a
/// `MemoryItem` and delegates to `service.upsert_insight`, which either
/// creates a new item or enriches an existing one.
///
/// Response outcome is lowercase: "created" or "enriched".
pub async fn upsert(
    State(state): State<AppState>,
    Path(topic): Path<String>,
    Json(body): Json<UpsertInsightRequest>,
) -> Result<Json<UpsertInsightResponse>, ApiError> {
    use agent_memory_core::types::type_tag;

    let mut tags = body.tags;

    // Inject type tag if insight_type is provided (same as store_insight).
    if let Some(insight_type) = &body.insight_type {
        let type_tag_str = type_tag(insight_type);
        if !tags.contains(&type_tag_str) {
            tags.push(type_tag_str);
        }
    }

    let metadata = Metadata {
        topic,
        related_topics: body.related_topics,
        tags,
        scope: body.scope,
        timestamp: Utc::now(),
        importance: body.importance,
    };

    let item = MemoryItem {
        key: body.key,
        content: body.content,
        metadata,
    };

    let outcome = state.memory.upsert_insight(item).await?;
    let outcome_str = outcome.as_str().to_string();
    let key = outcome.key().to_string();

    Ok(Json(UpsertInsightResponse {
        key,
        outcome: outcome_str,
    }))
}
