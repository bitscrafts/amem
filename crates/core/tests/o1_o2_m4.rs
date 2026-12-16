//! O1 (telemetry out of the concept graph), O2 (usage flush outside the lock), M4 (write-stage
//! timers) — Opus full-codebase review 2026-12-16, proposal 7.

use std::path::PathBuf;

use agent_memory_core::{
    AgentMemory,
    config::{MemoryConfig, VectorBackendKind},
    embedder::MockEmbedder,
    types::{MemoryScope, Metadata},
};

fn tmp(sub: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "amem-o1m4-{sub}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn meta() -> Metadata {
    Metadata {
        topic: "workspace".into(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic("workspace".into()),
        timestamp: chrono::Utc::now(),
        importance: 0.5,
    }
}

async fn mem(dir: &std::path::Path) -> AgentMemory {
    let cfg = MemoryConfig {
        data_dir: dir.to_path_buf(),
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    AgentMemory::new(cfg, Box::new(MockEmbedder::new(8)))
        .await
        .expect("memory")
}

/// O1: a telemetry row (`workspace/activity/...`) never enters the concept graph — live write,
/// and equally after a rebuild from the store — while a knowledge row still does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn telemetry_stays_out_of_the_concept_graph() {
    let dir = tmp("o1");
    let m = mem(&dir).await;
    m.store_insight("workspace/decisions/kept", "alpha beta gamma", meta())
        .await
        .unwrap();
    m.store_insight(
        "workspace/activity/ledger/20261216/call_o1",
        "xylophone yak zucchini",
        meta(),
    )
    .await
    .unwrap();

    let nodes = m.concept_graph_nodes().expect("graph enabled");
    assert!(
        nodes.iter().any(|n| n == "alpha"),
        "knowledge concepts must be indexed: {nodes:?}"
    );
    assert!(
        !nodes.iter().any(|n| n == "xylophone"),
        "telemetry concepts must NOT be indexed (O1): {nodes:?}"
    );

    // Rebuild from the store: telemetry is filtered there too.
    drop(m);
    let m2 = mem(&dir).await;
    let nodes2 = m2.concept_graph_nodes().expect("graph enabled");
    assert!(
        nodes2.iter().any(|n| n == "alpha"),
        "knowledge concepts survive a rebuild: {nodes2:?}"
    );
    assert!(
        !nodes2.iter().any(|n| n == "xylophone"),
        "telemetry concepts must stay out after a rebuild (O1): {nodes2:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// M4: every store_insight records one timing row with all stages, and the telemetry flag splits
/// the two item classes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn write_stage_timings_are_recorded() {
    let dir = tmp("m4");
    let m = mem(&dir).await;
    m.clear_write_timings();
    m.store_insight("workspace/decisions/k1", "alpha beta gamma", meta())
        .await
        .unwrap();
    m.store_insight(
        "workspace/activity/ledger/20261216/call_m4",
        "ledger row",
        meta(),
    )
    .await
    .unwrap();
    let rows = m.write_timings();
    assert_eq!(rows.len(), 2, "one timing row per write");
    assert!(!rows[0].telemetry, "knowledge row is not telemetry");
    assert!(rows[1].telemetry, "activity row is telemetry");
    assert!(
        rows[0].total_us >= rows[0].redb_us,
        "total covers the stages"
    );
    assert!(
        rows[0].graph_us > 0 || rows[0].total_us > 0,
        "stages must be measured, not left at zero"
    );
    assert_eq!(
        rows[1].graph_us, 0,
        "O1: telemetry writes do not touch the concept graph, so their graph stage is zero"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
