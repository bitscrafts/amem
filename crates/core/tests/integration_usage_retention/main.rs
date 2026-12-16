//! spec-06 — usage-driven retention: the wired-up rows from the TDD
//! Contract that need a real `AgentMemory` (R9, R10, R11, R12) or a real
//! `RedbStore` (R1), as opposed to the pure `search::decay_inputs` unit
//! tests in `search.rs`'s own `mod tests`.

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::consolidate::ConsolidateOptions;
use agent_memory_core::embedder::{Embedder, MockEmbedder};
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::store::RedbStore;
use agent_memory_core::types::{MemoryItem, MemoryScope, Metadata, UsageRecord};
use chrono::{Duration, Utc};
#[path = "../test_support.rs"]
mod test_support;

async fn make_memory(name: &str) -> AgentMemory {
    let data_dir = test_support::tmp_workspace(name);
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .unwrap()
}

fn meta(topic: &str, timestamp: chrono::DateTime<Utc>, importance: f32) -> Metadata {
    Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp,
        importance,
    }
}
mod part1;
mod part2;
