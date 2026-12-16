//! spec-08 (condense-before-evict, Part A): integration coverage for the
//! store/fulltext primitives ([`RedbStore::hard_delete_archived_unless_live`],
//! [`FulltextIndex::remove_item_if`]/[`FulltextIndex::contains_key`]) and the
//! `AgentMemory::run_eviction` runner that composes them with
//! `crate::condense`'s pure functions.
//!
//! `MockEmbedder(8)`, `concept_graph_enabled: true`, workspace `_tmp/` paths
//! via `test_support` — same conventions as every other integration test in
//! this crate.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use agent_memory_core::Error;
use agent_memory_core::condense::{
    CONDENSED_FROM_TAG_PREFIX, CONDENSED_TYPE_TAG, EvictionReport, build_condensation,
    condensed_key, is_condensation,
};
use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::consolidate::ConsolidateOptions;
use agent_memory_core::embedder::{Embedder, MockEmbedder};
use agent_memory_core::error::Result as AmemResult;
use agent_memory_core::fulltext::FulltextIndex;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::store::{ConditionalDelete, RedbStore};
use agent_memory_core::types::{MemoryScope, Metadata};
use chrono::Utc;
#[path = "../test_support.rs"]
mod test_support;

const DIM: usize = 8;

fn make_metadata(tags: &[&str], importance: f32) -> Metadata {
    Metadata {
        topic: "t".to_string(),
        related_topics: vec![],
        tags: tags.iter().map(|t| t.to_string()).collect(),
        scope: MemoryScope::Topic("t".to_string()),
        timestamp: Utc::now(),
        importance,
    }
}

async fn make_memory_with_embedder(
    name: &str,
    embedder: Box<dyn Embedder>,
) -> (AgentMemory, std::path::PathBuf) {
    let data_dir = test_support::tmp_workspace(name);
    let config = MemoryConfig {
        data_dir: data_dir.clone(),
        embedding_dim: DIM,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let memory = AgentMemory::new(config, embedder)
        .await
        .expect("AgentMemory::new");
    (memory, data_dir)
}

async fn make_memory(name: &str) -> (AgentMemory, std::path::PathBuf) {
    make_memory_with_embedder(name, Box::new(MockEmbedder::new(DIM))).await
}

/// Store `key`/`content` live, then immediately archive it — the shape every
/// eviction candidate in this file starts from.
async fn store_and_archive(memory: &AgentMemory, key: &str, content: &str, tags: &[&str]) {
    memory
        .store_insight(key, content, make_metadata(tags, 0.5))
        .await
        .unwrap();
    memory.archive_item(key).await.unwrap();
}

/// A [`MockEmbedder`] wrapper that can be switched, mid-test, to fail every
/// `embed` call whose text contains `zqxfail` — lets a test arm the failure
/// AFTER setup writes (which must themselves succeed) so only the
/// eviction-triggered condensation write fails.
struct SwitchableEmbedder {
    inner: MockEmbedder,
    fail_on_zqxfail: Arc<AtomicBool>,
}

impl SwitchableEmbedder {
    fn new(dim: usize) -> (Self, Arc<AtomicBool>) {
        let flag = Arc::new(AtomicBool::new(false));
        (
            Self {
                inner: MockEmbedder::new(dim),
                fail_on_zqxfail: Arc::clone(&flag),
            },
            flag,
        )
    }
}

#[async_trait::async_trait]
impl Embedder for SwitchableEmbedder {
    async fn embed(&self, text: &str) -> AmemResult<Vec<f32>> {
        if self.fail_on_zqxfail.load(Ordering::SeqCst) && text.contains("zqxfail") {
            return Err(Error::Embedding("injected failure (zqxfail)".to_string()));
        }
        self.inner.embed(text).await
    }

    fn dimension(&self) -> usize {
        self.inner.dimension()
    }
}
mod part1;
mod part2;
