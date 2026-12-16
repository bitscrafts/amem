//! Integration tests for the consolidation engine
//! ([`agent_memory_core::consolidate::consolidate`] and
//! [`agent_memory_core::memory::AgentMemory::consolidate`]), covering
//! decay-based archival, grace-period eviction, and near-duplicate
//! merging, per `PLAN.md`'s "Data lifecycle" row and Stage 5.

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::consolidate::{ConsolidateOptions, merge_winner_is_a};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::types::{MemoryItem, MemoryScope, Metadata};
use chrono::{Duration, Utc};
#[path = "../test_support.rs"]
mod test_support;

// ---------------------------------------------------------------------------
// spec-03 part 1 — protected items (`pinned`) and the skip counter.
// ---------------------------------------------------------------------------

/// Build a memory with one item whose decayed importance is far below
/// `decay_floor` (importance 0.01, timestamp 300 days old → 0.01 × 0.5^(300/29.5)
/// ≈ 0.0000095 < 0.05), and return the memory plus the key.
async fn pinned_case(name: &str, tags: Vec<&str>) -> (AgentMemory, String, ConsolidateOptions) {
    let data_dir = test_support::tmp_workspace(name);
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let memory = AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .unwrap();

    let meta = Metadata {
        topic: "test".to_string(),
        related_topics: vec![],
        tags: tags.into_iter().map(|t| t.to_string()).collect(),
        scope: MemoryScope::Topic("test".to_string()),
        timestamp: Utc::now() - Duration::days(300),
        importance: 0.01_f32,
    };
    let key = "spec03-item".to_string();
    memory
        .store_insight(&key, "a stale item deep below the decay floor", meta)
        .await
        .unwrap();

    let opts = ConsolidateOptions {
        disable_llm: true,
        ..Default::default()
    };
    (memory, key, opts)
}

// ---------------------------------------------------------------------------
// spec-03 part 3 — the archive grace period is honoured.
// ---------------------------------------------------------------------------

/// Build a memory holding one item that will be archived by decay, store it,
/// and return the memory so the caller can run consolidations against it.
///
/// `archive_item` stamps `archived_at: Utc::now()` with no injection path, so
/// the two-run shape below is how a grace expiry is exercised without a
/// production test hook: run 1 archives the item; run 2's cutoff is then
/// compared against an `archived_at` that is strictly in the past.
async fn memory_with_one_archivable(name: &str) -> AgentMemory {
    let data_dir = test_support::tmp_workspace(name);
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let memory = AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .unwrap();

    let meta = Metadata {
        topic: "test".to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic("test".to_string()),
        timestamp: Utc::now() - Duration::days(300),
        importance: 0.01_f32,
    };
    memory
        .store_insight("grace-item", "stale content", meta)
        .await
        .unwrap();
    memory
}
mod part1;
mod part2;
mod part3;
