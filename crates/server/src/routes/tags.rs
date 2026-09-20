//! `GET /v1/memory/{topic}/tag/{tag}` — tag lookup.

use axum::extract::{Path, State};
use axum::Json;
use serde::Serialize;

use crate::error::ApiError;
use crate::state::AppState;

/// Response body for `GET /v1/memory/{topic}/tag/{tag}`.
#[derive(Debug, Serialize)]
pub struct TagResponse {
    /// Items tagged with `{tag}`, most-recent first — see
    /// `agent_memory_core::AgentMemory::retrieve_by_tag`'s ordering
    /// contract.
    pub items: Vec<agent_memory_core::MemoryItem>,
}

/// Handler for `GET /v1/memory/{topic}/tag/{tag}`.
///
/// `topic` is accepted for URL-shape symmetry with the other
/// `/v1/memory/{topic}/...` routes (per `PLAN.md`), but
/// `agent_memory_core::AgentMemory::retrieve_by_tag` itself is not
/// topic-scoped — see that method's doc comment. Reconcile at
/// implementation time: most likely, filter the returned items by
/// `metadata.topic == topic` (plus scope-visibility rules, mirroring
/// `retrieve_semantic`'s topic-filtering TODO) here in the handler, since
/// `retrieve_by_tag`'s signature does not currently take a topic.
pub async fn by_tag(
    State(state): State<AppState>,
    Path((topic, tag)): Path<(String, String)>,
) -> Result<Json<TagResponse>, ApiError> {
    use agent_memory_core::MemoryScope;

    let all = state.memory.retrieve_by_tag(&tag, 100).await?;
    // Filter to items visible to topic (topic-scoped for this topic, global, or shared including this topic).
    let items: Vec<_> = all
        .into_iter()
        .filter(|item| match &item.metadata.scope {
            MemoryScope::Global => true,
            MemoryScope::Topic(t) => t == &topic || item.metadata.topic == topic,
            MemoryScope::Shared(topics) => {
                item.metadata.topic == topic || topics.contains(&topic)
            }
        })
        .collect();
    Ok(Json(TagResponse { items }))
}
