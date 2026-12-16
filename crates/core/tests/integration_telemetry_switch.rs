//! Telemetry switch: with AGENT_MEMORY_TELEMETRY=0 a telemetry row is accepted but not stored,
//! while a knowledge row still lands; restoring the default lets telemetry land again.

use std::path::PathBuf;

fn tmp(sub: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "amem-telemetry-switch-{sub}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Telemetry switch (operator, 2026-12-16): AGENT_MEMORY_TELEMETRY=0 makes store_insight accept a
/// telemetry row without storing it; a knowledge row still lands. Restores the variable afterwards.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn telemetry_switch_stops_storing_telemetry_rows() {
    use agent_memory_core::{
        AgentMemory,
        config::{MemoryConfig, VectorBackendKind},
        embedder::MockEmbedder,
        types::Metadata,
    };

    let dir = tmp("telemetry");
    let cfg = MemoryConfig {
        data_dir: dir.clone(),
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: false,
    };
    let memory = AgentMemory::new(cfg, Box::new(MockEmbedder::new(8)))
        .await
        .expect("memory");
    let meta = |topic: &str| Metadata {
        topic: topic.into(),
        related_topics: vec![],
        tags: vec![],
        scope: agent_memory_core::types::MemoryScope::Topic("workspace".into()),
        timestamp: chrono::Utc::now(),
        importance: 0.5,
    };

    // SAFETY: this test binary is single-test-process; the variable is restored below.
    unsafe { std::env::set_var("AGENT_MEMORY_TELEMETRY", "0") };
    memory
        .store_insight(
            "workspace/activity/ledger/20261216/call_x",
            "[ledger] tool=terminal status=ok",
            meta("workspace"),
        )
        .await
        .expect("telemetry row accepted");
    memory
        .store_insight(
            "workspace/decisions/kept",
            "a knowledge row",
            meta("workspace"),
        )
        .await
        .expect("knowledge row stored");

    let stats = memory.store_stats().await.expect("stats");
    assert_eq!(
        stats.live_items, 1,
        "telemetry must not be stored while disabled; the knowledge row must be"
    );
    let got = memory
        .get_item("workspace/activity/ledger/20261216/call_x")
        .await
        .expect("get");
    assert!(got.is_none(), "the disabled telemetry row is absent");

    unsafe { std::env::remove_var("AGENT_MEMORY_TELEMETRY") };
    memory
        .store_insight(
            "workspace/activity/ledger/20261216/call_y",
            "[ledger] tool=terminal status=ok",
            meta("workspace"),
        )
        .await
        .expect("telemetry row stored with the switch back on");
    let stats2 = memory.store_stats().await.expect("stats");
    assert_eq!(
        stats2.live_items, 2,
        "with the default switch telemetry lands"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
