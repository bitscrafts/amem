#![cfg(feature = "llm")]
//! spec-39 (DEF-055/B1): the pair lanes skip telemetry, timing per step is recorded, and
//! knowledge near-duplicates still merge (control).

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::consolidate::ConsolidateOptions;
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::types::{MemoryScope, Metadata};
use chrono::Utc;

fn meta() -> Metadata {
    Metadata {
        topic: "workspace".to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic("workspace".to_string()),
        timestamp: Utc::now(),
        importance: 0.5,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn telemetry_is_never_a_pair_candidate_and_steps_are_timed() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = MemoryConfig {
        data_dir: dir.path().to_path_buf(),
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: false,
    };
    let mem = AgentMemory::new(cfg, Box::new(MockEmbedder::new(8)))
        .await
        .expect("memory");
    let content = "alpha beta gamma delta epsilon";
    let mut keys: Vec<&str> = Vec::new();
    for k in ["workspace/notes/k1", "workspace/notes/k2"] {
        mem.store_insight(k, content, meta())
            .await
            .expect("store k");
        keys.push(k);
    }
    let telemetry = [
        "workspace/activity/ledger/20261218/t1",
        "workspace/activity/ledger/20261218/t2",
    ];
    for k in telemetry {
        mem.store_insight(k, content, meta())
            .await
            .expect("store t");
    }
    mem.flush().await.expect("flush");

    let report = mem
        .consolidate(ConsolidateOptions {
            disable_llm: true,
            synthesise: false,
            ..Default::default()
        })
        .await
        .expect("consolidate");

    // Two telemetry items x at least two lanes (lexical + conflict); cosine adds one more pass
    // when the fastembed-onnx feature is compiled, so the count is even and >= 4.
    assert_eq!(
        report.pair_lanes_skipped_telemetry % 2,
        0,
        "counted once per lane pass: {}",
        report.pair_lanes_skipped_telemetry
    );
    assert!(
        report.pair_lanes_skipped_telemetry >= 4,
        "telemetry skipped by the pair lanes: {}",
        report.pair_lanes_skipped_telemetry
    );
    // Control: the knowledge near-duplicate still merges, and no telemetry key is its winner.
    assert!(
        report.duplicates_merged >= 1,
        "knowledge near-duplicate must merge: {report:?}"
    );
    assert!(
        report
            .merged_keys
            .iter()
            .all(|k| !k.starts_with("workspace/activity/")),
        "telemetry must never win/enter a merge: {:?}",
        report.merged_keys
    );
    for k in telemetry {
        assert!(
            mem.get_item(k).await.expect("get").is_some(),
            "telemetry item {k} must stay live"
        );
    }
    // Per-step timing and total time are recorded.
    assert!(
        report.step_elapsed_s.contains_key("lexical"),
        "{:?}",
        report.step_elapsed_s
    );
    assert!(
        report.step_elapsed_s.contains_key("conflict"),
        "{:?}",
        report.step_elapsed_s
    );
    assert!(report.total_elapsed_s >= 0.0);
    assert!(!report.cancelled);
    let _ = keys;
}
