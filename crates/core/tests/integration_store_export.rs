//! spec-47 (DEF-058): the online snapshot export is consistent under one read transaction.

use agent_memory_core::MemoryService;
use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::store::RedbStore;
use agent_memory_core::types::{MemoryScope, Metadata};
use chrono::Utc;

fn meta() -> Metadata {
    Metadata {
        topic: "workspace".to_string(),
        related_topics: vec![],
        tags: vec!["spec47".to_string()],
        scope: MemoryScope::Topic("workspace".to_string()),
        timestamp: Utc::now(),
        importance: 0.5,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn export_is_a_consistent_point_in_time_snapshot_of_the_live_store() {
    let live = tempfile::tempdir().unwrap();
    let snap = tempfile::tempdir().unwrap();
    let cfg = MemoryConfig {
        data_dir: live.path().to_path_buf(),
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: false,
    };
    let mem = AgentMemory::new(cfg, Box::new(MockEmbedder::new(8)))
        .await
        .expect("memory");
    for i in 0..3 {
        mem.store_insight(
            &format!("workspace/notes/e{i}"),
            &format!("export test note {i}"),
            meta(),
        )
        .await
        .expect("store");
    }
    mem.flush().await.expect("flush");
    let dst = snap.path().join("agent-memory.redb");
    // Export while the service (this AgentMemory) holds the store open and keeps writing.
    let summary = mem.export_snapshot(&dst, 10).await.expect("online export");
    assert_eq!(
        summary.items_rows, 3,
        "snapshot sees the three items at export time"
    );
    assert!(summary.total_rows >= 3);
    assert_eq!(summary.dst_bytes, std::fs::metadata(&dst).unwrap().len());
    // Writes AFTER the export must not appear in the snapshot (point-in-time consistency).
    for i in 3..5 {
        mem.store_insight(
            &format!("workspace/notes/e{i}"),
            &format!("export test note {i}"),
            meta(),
        )
        .await
        .expect("store later");
    }
    mem.flush().await.expect("flush");
    drop(mem);
    let reopened = RedbStore::open(snap.path()).expect("open snapshot as a store");
    assert!(reopened.get_item("workspace/notes/e1").unwrap().is_some());
    assert!(
        reopened.get_item("workspace/notes/e4").unwrap().is_none(),
        "a write after the export must not be in the snapshot"
    );
    // Refuses to overwrite an existing destination.
    let live2 = RedbStore::open(live.path()).expect("reopen live");
    let err = live2.export_snapshot(&dst, 10).unwrap_err();
    assert!(err.contains("already exists"), "{err}");
}
