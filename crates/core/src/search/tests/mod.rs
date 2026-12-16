use super::*;

use crate::types::{MemoryItem, MemoryScope, Metadata, UsageRecord};
use chrono::Duration;
// -----------------------------------------------------------------
// spec-03 part 2 — half-life ladder and query-time decay floor.
// These are RED until `half_life_for` / `query_decay_floor` exist.
// -----------------------------------------------------------------

pub(super) fn item_with(tags: &[&str], scope: MemoryScope) -> MemoryItem {
    MemoryItem {
        key: "k".to_string(),
        content: "c".to_string(),
        metadata: Metadata {
            topic: "t".to_string(),
            related_topics: vec![],
            tags: tags.iter().map(|t| t.to_string()).collect(),
            scope,
            timestamp: Utc::now(),
            importance: 0.5,
        },
    }
}

pub(super) fn topic_scoped(tags: &[&str]) -> MemoryItem {
    item_with(tags, MemoryScope::Topic("t".to_string()))
}

// -----------------------------------------------------------------
// spec-06 — usage-driven retention: decay_inputs and its inputs.
// -----------------------------------------------------------------

pub(super) fn usage(
    surfaced: u32,
    read: u32,
    last_surfaced: Option<i64>,
    last_read: Option<i64>,
) -> UsageRecord {
    UsageRecord {
        surfaced,
        read,
        last_surfaced,
        last_read,
        day_bucket: 0,
        day_increments: 0,
    }
}
mod part1;
