//! Integration tests for cross-restart persistence (Spec S2, Phase 2):
//!
//! 1. Embeddings written by `store_insight` must be persisted to the redb
//!    `VECTORS` table and the HNSW index rebuilt from them at startup, so
//!    `retrieve_semantic` survives a process restart.
//! 2. The `ConceptGraph` must be saved on the `store_insight` path so
//!    graph query expansion (`retrieve_related`) survives a restart.
//! 3. Removal paths (`archive_item`, consolidate eviction) must delete the
//!    corresponding `VECTORS` row so the startup rebuild reflects deletions.
//! 4. Corrupt `VECTORS` rows are skipped with a warning — startup never
//!    aborts because of one bad row.

use std::path::{Path, PathBuf};

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::store::RedbStore;
use agent_memory_core::types::{MemoryItem, MemoryScope, Metadata};
use chrono::Utc;
#[path = "../test_support.rs"]
mod test_support;

const DIM: usize = 8;

fn config_for(data_dir: PathBuf) -> MemoryConfig {
    MemoryConfig {
        data_dir,
        embedding_dim: DIM,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    }
}

async fn open_memory(data_dir: &Path) -> AgentMemory {
    AgentMemory::new(
        config_for(data_dir.to_path_buf()),
        Box::new(MockEmbedder::new(DIM)),
    )
    .await
    .expect("AgentMemory::new")
}

fn metadata(topic: &str, tags: &[&str]) -> Metadata {
    Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: tags.iter().map(|t| t.to_string()).collect(),
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp: Utc::now(),
        importance: 0.8,
    }
}

/// Twenty varied (key, topic, content) fixtures spanning three topics.
fn corpus() -> Vec<(String, String, String)> {
    let entries: [(&str, &str); 20] = [
        (
            "async",
            "tokio async runtime scheduling with worker threads",
        ),
        (
            "async",
            "process pooling reduces agent spawn latency tenfold",
        ),
        (
            "async",
            "blocking tasks belong on a dedicated executor pool",
        ),
        (
            "async",
            "channel backpressure prevents unbounded queue growth",
        ),
        (
            "async",
            "cooperative yielding keeps the scheduler responsive",
        ),
        (
            "async",
            "structured concurrency simplifies task cancellation",
        ),
        (
            "async",
            "work stealing balances load across runtime workers",
        ),
        (
            "vector",
            "int8 scalar quantization compresses embeddings fourfold",
        ),
        (
            "vector",
            "hnsw graphs trade memory for sublinear nearest neighbour search",
        ),
        (
            "vector",
            "cosine similarity favours direction over magnitude",
        ),
        (
            "vector",
            "product quantization achieves higher compression ratios",
        ),
        (
            "vector",
            "calibration samples determine the quantizer codebook range",
        ),
        ("vector", "recall degrades when ef search is set too low"),
        (
            "vector",
            "embedding dimensionality drives index memory footprint",
        ),
        (
            "graph",
            "concept cooccurrence graphs enable query expansion",
        ),
        (
            "graph",
            "reciprocal rank fusion merges heterogeneous rankings",
        ),
        ("graph", "temporal decay downweights stale memory items"),
        (
            "graph",
            "petgraph adjacency structures support weighted traversal",
        ),
        ("graph", "bigram concepts capture short phrase semantics"),
        (
            "graph",
            "hybrid retrieval combines lexical and semantic evidence",
        ),
    ];
    entries
        .iter()
        .enumerate()
        .map(|(i, (topic, content))| {
            (
                format!("{topic}/item-{i}"),
                topic.to_string(),
                content.to_string(),
            )
        })
        .collect()
}

async fn store_corpus(memory: &AgentMemory) {
    for (key, topic, content) in corpus() {
        memory
            .store_insight(&key, &content, metadata(&topic, &[topic.as_str()]))
            .await
            .unwrap_or_else(|e| panic!("store_insight({key}): {e}"));
    }
}

async fn top_k_keys(memory: &AgentMemory, query: &str, k: usize) -> Vec<String> {
    top_k_scored(memory, query, k)
        .await
        .into_iter()
        .map(|(key, _)| key)
        .collect()
}

async fn top_k_scored(memory: &AgentMemory, query: &str, k: usize) -> Vec<(String, f64)> {
    memory
        .retrieve_semantic(None, query, k)
        .await
        .unwrap_or_else(|e| panic!("retrieve_semantic({query}): {e}"))
        .into_iter()
        .map(|(item, score)| (item.key, score))
        .collect()
}
mod part1;
