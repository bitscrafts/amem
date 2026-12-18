//! DEF-054 (spec-38): the store reports its file size, and `compact_file` runs on an idle store
//! and reports the measured outcome truthfully.
//!
//! Measured 2026-12-18 with redb 2.6.3: `Database::compact()` returns `true` on a store where 300
//! of 400 large keys were archive+hard-deleted (really gone), and the closed file GREW from
//! 4.7 MB to 8.9 MB; a second compact returns `false` without shrinking. So this test asserts what
//! is true: the outcome numbers match the file before/after, every item survives, the evicted keys
//! are gone, and nothing here claims a size reduction. Reclaiming space needs DEF-054b (rebuild).

use agent_memory_core::MemoryService;
use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::store::RedbStore;
use agent_memory_core::types::{MemoryItem, MemoryScope, Metadata};
use chrono::Utc;

async fn make_memory(dir: &std::path::Path) -> AgentMemory {
    let config = MemoryConfig {
        data_dir: dir.to_path_buf(),
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: false,
    };
    AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .unwrap()
}

fn meta(topic: &str) -> Metadata {
    Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: vec!["compact-test".to_string()],
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp: Utc::now(),
        importance: 0.5,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compact_reports_before_and_after_and_keeps_every_item() {
    let dir = tempfile::tempdir().unwrap();
    let store = RedbStore::open(dir.path()).unwrap();
    let body_unit = "lorem ipsum dolor sit amet consectetur adipiscing elit ".repeat(140);
    for i in 0..400usize {
        let item = MemoryItem {
            key: format!("amem/compact/{i}"),
            content: format!("item {i} {body_unit}"),
            metadata: meta("amem"),
        };
        store.store_item(&item).unwrap();
    }
    for i in 0..300usize {
        // Archive first, then hard-delete: hard_delete_item only removes ARCHIVE rows, so the
        // archive+delete pair is how a key truly leaves the store (the eviction path).
        store.archive_item(&format!("amem/compact/{i}")).unwrap();
        store
            .hard_delete_item(&format!("amem/compact/{i}"))
            .unwrap();
    }
    // Close the handle first so the on-disk length includes everything redb flushed, then
    // reopen to compact.
    drop(store);
    let before = std::fs::metadata(dir.path().join("agent-memory.redb"))
        .unwrap()
        .len();
    let store = RedbStore::open(dir.path()).unwrap();
    let out = store
        .compact_file()
        .expect("compaction must run on an idle store");
    assert_eq!(out.before_bytes, before, "before_bytes is the size it saw");
    assert_eq!(
        out.after_bytes,
        store.file_len(),
        "after_bytes is the measured size"
    );
    assert!(out.compacted, "redb reports the rewrite: {out:?}");
    // Measured fact (redb 2.6.3): compact() on this workload does NOT shrink the file — it
    // rewrote 4.7 MB into 8.9 MB. No shrink is claimed here; reclaiming space is DEF-054b.
    // Every survivor is still readable and the deleted keys are gone.
    let item = store
        .get_item("amem/compact/399")
        .unwrap()
        .expect("item survives compaction");
    assert!(item.content.starts_with("item 399 "), "body intact");
    let keys = store.list_all_keys().unwrap();
    assert_eq!(
        keys.len(),
        100,
        "100 survivors, the 300 hard-deleted keys are gone"
    );
    assert!(!keys.contains(&"amem/compact/0".to_string()));
    assert!(keys.contains(&"amem/compact/399".to_string()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compact_on_a_tiny_store_is_a_noop_not_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let mem = make_memory(dir.path()).await;
    mem.store_insight("amem/tiny/1", "one small item", meta("amem"))
        .await
        .unwrap();
    mem.flush().await.unwrap();
    let out = mem
        .compact_store()
        .await
        .expect("a fresh store compacts without error");
    assert_eq!(
        out.after_bytes,
        mem.store_redb_bytes(),
        "measured size matches"
    );
    assert!(mem.get_item("amem/tiny/1").await.unwrap().is_some());
}
