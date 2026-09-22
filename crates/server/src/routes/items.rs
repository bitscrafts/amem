//! `GET /v1/memory/:topic/items/*key`  — retrieve a single memory item.
//! `DELETE /v1/memory/:topic/items/*key` — archive (soft-delete) an item.
//!
//! The `:topic` segment is accepted for URL symmetry and authorization context
//! but is not used as a filter — keys are globally unique in the `ITEMS` table
//! and the store's `get_item` / `archive_item` accept the raw key directly.
//!
//! The `*key` wildcard captures the remainder of the path including any `/`
//! characters, so keys with slashes (e.g.
//! `agent-memory/architecture/three-layer-consolidation`) do not require
//! percent-encoding in the URL.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Serialize;

use crate::error::ApiError;
use crate::state::AppState;

// ---------------------------------------------------------------------------
// Response DTOs
// ---------------------------------------------------------------------------

/// Metadata as returned by the `GET /v1/memory/:topic/items/*key` endpoint.
#[derive(Debug, Serialize)]
pub struct MetadataDto {
    /// Primary research topic this item belongs to.
    pub topic: String,
    /// Other topics this item is relevant to.
    pub related_topics: Vec<String>,
    /// Free-form tags.
    pub tags: Vec<String>,
    /// Visibility scope (`{"type":"topic","topic":"..."}`, `{"type":"global"}`,
    /// or `{"type":"shared","topics":[...]}`).
    pub scope: agent_memory_core::MemoryScope,
    /// ISO-8601 creation/last-updated timestamp.
    pub timestamp: chrono::DateTime<chrono::Utc>,
    /// Importance score in `[0.0, 1.0]`.
    pub importance: f32,
}

/// Response body for `GET /v1/memory/:topic/items/*key`.
#[derive(Debug, Serialize)]
pub struct MemoryItemDto {
    /// Unique item key (primary key in the `ITEMS` redb table).
    pub key: String,
    /// Stored insight text.
    pub content: String,
    /// Item metadata.
    pub metadata: MetadataDto,
    /// spec-04: read-side usage counters. **Absent** (not zero) for an item
    /// that has never been surfaced or read, so a consumer can distinguish
    /// "no usage" from "usage of zero".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<UsageDto>,
}

/// spec-04: usage counters as returned on the wire.
#[derive(Debug, Serialize)]
pub struct UsageDto {
    /// Times the item appeared in results actually returned to a caller.
    pub surfaced: u32,
    /// Times the item was fetched directly by key.
    pub read: u32,
    /// Unix seconds (UTC) of the most recent surfacing.
    pub last_surfaced: Option<i64>,
    /// Unix seconds (UTC) of the most recent direct read.
    pub last_read: Option<i64>,
}

impl From<agent_memory_core::UsageRecord> for UsageDto {
    fn from(r: agent_memory_core::UsageRecord) -> Self {
        Self {
            surfaced: r.surfaced,
            read: r.read,
            last_surfaced: r.last_surfaced,
            last_read: r.last_read,
        }
    }
}

impl From<agent_memory_core::MemoryItem> for MemoryItemDto {
    fn from(item: agent_memory_core::MemoryItem) -> Self {
        Self {
            key: item.key,
            content: item.content,
            // Filled in by the handler, which is the only place that can read
            // the usage record; the conversion itself stays pure.
            usage: None,
            metadata: MetadataDto {
                topic: item.metadata.topic,
                related_topics: item.metadata.related_topics,
                tags: item.metadata.tags,
                scope: item.metadata.scope,
                timestamp: item.metadata.timestamp,
                importance: item.metadata.importance,
            },
        }
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// `GET /v1/memory/:topic/items/*key`
///
/// Retrieve a single live memory item by its key.
///
/// - `200 OK` + [`MemoryItemDto`] JSON if the item exists.
/// - `404 Not Found` if the key is absent, archived, or hard-deleted.
///
/// The `*key` wildcard captures the full remainder of the path, allowing
/// keys that contain `/` without percent-encoding:
/// ```text
/// GET /v1/memory/agent-memory/items/agent-memory/architecture/three-layer-consolidation
/// ```
/// captures `agent-memory/architecture/three-layer-consolidation` as the key.
pub async fn get_item(
    State(state): State<AppState>,
    Path((_topic, key)): Path<(String, String)>,
) -> Result<Json<MemoryItemDto>, ApiError> {
    match state.memory.get_item(&key).await? {
        Some(item) => {
            let mut dto = MemoryItemDto::from(item);
            // spec-04 R8: `usage_for` flushes pending deltas first, so the
            // caller observes its own read rather than a stale record.
            dto.usage = state.memory.usage_for(&key).await?.map(UsageDto::from);
            Ok(Json(dto))
        }
        None => Err(ApiError::Core(agent_memory_core::Error::NotFound(
            key.clone(),
        ))),
    }
}

/// `DELETE /v1/memory/:topic/items/*key`
///
/// Archive (soft-delete) a memory item immediately.
///
/// Moves the item from the live `ITEMS` table into `ARCHIVE` with the
/// current UTC timestamp.  The item is permanently removed from all
/// index tables in the same atomic transaction.  After the
/// `ConsolidateOptions::archive_grace_days` grace period, the item is
/// eligible for hard deletion by the next `consolidate()` run.
///
/// - `204 No Content` on success.
/// - `404 Not Found` if the key is already absent or archived.
pub async fn delete_item(
    State(state): State<AppState>,
    Path((_topic, key)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    // Check existence first so we can return 404 for missing keys.
    // archive_item() itself is idempotent (returns Ok(()) if absent),
    // so we need the explicit get_item check for the 404 contract.
    match state.memory.get_item(&key).await? {
        None => Err(ApiError::Core(agent_memory_core::Error::NotFound(
            key.clone(),
        ))),
        Some(_) => {
            state.memory.archive_item(&key).await?;
            Ok(StatusCode::NO_CONTENT)
        }
    }
}
