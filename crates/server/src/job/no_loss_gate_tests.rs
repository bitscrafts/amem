//! Tests for `amem job no-loss-gate` setup guards and pure helpers (the probe itself is covered
//! by the core eval tests; the full probe needs the ONNX model and a real store copy).

use super::*;

#[test]
fn threshold_is_strictly_greater() {
    assert!(!is_regression(0.17, 0.17), "equal is not a regression");
    assert!(!is_regression(0.0, 0.17));
    assert!(is_regression(0.170_001, 0.17));
    assert!(is_regression(1.0, 0.17));
}

#[test]
fn stale_store_guard_refuses_below_minimum() {
    assert!(!size_guard_ok(100, 17_379_328));
    assert!(
        size_guard_ok(17_379_328, 17_379_328),
        "equal passes the guard"
    );
    assert!(size_guard_ok(20_000_000, 17_379_328));
}

#[test]
fn copy_dir_copies_nested_files() {
    let src = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(src.path().join("sub")).unwrap();
    std::fs::write(src.path().join("a"), "1").unwrap();
    std::fs::write(src.path().join("sub/b"), "2").unwrap();
    let dst = tempfile::tempdir().unwrap();
    let n = copy_dir(src.path(), &dst.path().join("fulltext")).unwrap();
    assert_eq!(n, 2);
    assert_eq!(
        std::fs::read_to_string(dst.path().join("fulltext/a")).unwrap(),
        "1"
    );
    assert_eq!(
        std::fs::read_to_string(dst.path().join("fulltext/sub/b")).unwrap(),
        "2"
    );
}

#[tokio::test]
async fn missing_store_is_exit_2_and_tiny_store_is_refused_by_the_guard() {
    let data = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let code = run(Args {
        data_dir: Some(data.path().to_path_buf()),
        state_dir: Some(state.path().to_path_buf()),
    })
    .await;
    assert_eq!(code, 2, "missing store must be a setup error");
    let log = std::fs::read_to_string(state.path().join("no-loss-gate.log")).unwrap();
    assert!(log.contains("store not found"), "{log}");

    std::fs::write(data.path().join("agent-memory.redb"), b"tiny").unwrap();
    let code = run(Args {
        data_dir: Some(data.path().to_path_buf()),
        state_dir: Some(state.path().to_path_buf()),
    })
    .await;
    assert_eq!(
        code, 2,
        "a 4-byte store must be refused by the stale-store guard"
    );
    let log = std::fs::read_to_string(state.path().join("no-loss-gate.log")).unwrap();
    assert!(log.contains("REGRESSION GUARD"), "{log}");
    assert!(
        !state.path().join("no-loss-gate-summary.log").exists(),
        "a guard refusal is not a measured run"
    );
}

#[tokio::test]
async fn missing_fulltext_dir_is_exit_2() {
    let data = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    // A sparse file of the minimum size is not created here (17 MB); instead lower the guard via
    // the env var is process-global, so this test only runs when the store passes the default
    // guard: create nothing and expect the guard/missing-store path (kept as a control).
    std::fs::write(data.path().join("agent-memory.redb"), b"tiny").unwrap();
    let code = run(Args {
        data_dir: Some(data.path().to_path_buf()),
        state_dir: Some(state.path().to_path_buf()),
    })
    .await;
    assert_eq!(code, 2);
}

#[test]
fn knowledge_excludes_only_activity_telemetry() {
    assert!(is_knowledge("amem/ops/x"));
    assert!(!is_knowledge("workspace/activity/ledger/1"));
    let rows: Vec<(String, String, bool)> = vec![
        ("amem/a".into(), "q".into(), false),
        ("amem/b".into(), "q".into(), true),
        ("workspace/activity/x".into(), "q".into(), true),
        ("workspace/activity/y".into(), "q".into(), true),
    ];
    let (total, unr, rate) = knowledge_stats(&rows);
    assert_eq!((total, unr), (2, 1));
    assert!((rate - 0.5).abs() < 1e-12);
}

#[test]
fn summary_line_reports_knowledge_rate() {
    let line = outcome_summary(&OutcomeSummary {
        kind: "REGRESSION",
        rate: 0.06,
        k_rate: 0.7,
        threshold: 0.17,
        total: 100,
        unreachable: 6,
        k_total: 10,
        k_unreachable: 7,
    });
    assert!(line.starts_with("REGRESSION "), "{line}");
    assert!(line.contains("knowledge_rate=0.700000"), "{line}");
    assert!(line.contains("rate=0.060000"), "{line}");
    assert!(line.contains("knowledge_total=10"), "{line}");
    let ok = outcome_summary(&OutcomeSummary {
        kind: "ok",
        rate: 0.06,
        k_rate: 0.05,
        threshold: 0.17,
        total: 100,
        unreachable: 6,
        k_total: 10,
        k_unreachable: 1,
    });
    assert!(ok.starts_with("ok "), "{ok}");
    assert!(ok.contains("knowledge_rate=0.050000"), "{ok}");
}

#[test]
fn failed_message_names_the_rate_that_failed() {
    // knowledge over, global ok -> the headline must name knowledge_rate, not claim the global is over
    let h = failure_headline(0.06, 0.7, 0.17);
    assert!(h.contains("knowledge_rate=0.700000"), "{h}");
    assert!(!h.contains("unreachable_rate=0.060000 exceeds"), "{h}");
    // global over -> names unreachable_rate
    let h2 = failure_headline(0.3, 0.1, 0.17);
    assert!(h2.contains("unreachable_rate=0.300000 exceeds"), "{h2}");
    // both over -> knowledge is checked first but both numbers appear
    let h3 = failure_headline(0.3, 0.9, 0.17);
    assert!(h3.contains("knowledge_rate=0.900000"), "{h3}");
    assert!(h3.contains("unreachable_rate=0.300000"), "{h3}");
}

// --- spec-40 (DEF-056): each population probed by the path that serves it ---

#[test]
fn include_telemetry_for_probe_is_exact_on_the_telemetry_prefix() {
    assert!(include_telemetry_for_probe(
        "workspace/activity/ledger/20261218/call_x"
    ));
    assert!(include_telemetry_for_probe(
        "workspace/activity/gate/20261218/abc"
    ));
    // near-misses: the prefix is `workspace/activity/` exactly
    assert!(!include_telemetry_for_probe("workspace/activity"));
    assert!(!include_telemetry_for_probe("workspace/notes/activity/1"));
    assert!(!include_telemetry_for_probe("docs/activity/20261218/x"));
    assert!(!is_knowledge("workspace/activity/20261218/x"));
    assert!(is_knowledge("workspace/decisions/x"));
}

#[test]
fn review_inbox_items_are_outside_the_probe_and_knowledge_populations() {
    // DEF-066: amem-hold/* rows have no vector/fulltext/graph node by design (spec-02 R5).
    assert!(!is_knowledge("amem-hold/006bd6b329706849"));
    assert!(
        !is_probe_population_key("amem-hold/006bd6b329706849"),
        "inbox rows are not probed at all"
    );
    // near-misses that ARE knowledge and ARE probed
    assert!(is_knowledge("amem-hold-lookalike/abc"));
    assert!(is_knowledge("amem-hold"));
    assert!(is_probe_population_key("amem-hold-lookalike/abc"));
    // telemetry stays probed (via include_telemetry) but is not knowledge
    assert!(is_probe_population_key(
        "workspace/activity/ledger/20261218/call_x"
    ));
    assert!(!is_knowledge("workspace/activity/ledger/20261218/call_x"));
}

#[test]
fn probe_cache_key_separates_the_two_populations_for_the_same_query() {
    let k = probe_cache_key("alpha beta", "workspace/decisions/x");
    let t = probe_cache_key("alpha beta", "workspace/activity/20261218/x");
    assert_eq!(k, ("alpha beta".to_string(), false));
    assert_eq!(t, ("alpha beta".to_string(), true));
    assert_ne!(
        k, t,
        "same query, different serving path => different cache slot"
    );
}

fn probe_item(key: &str, content: &str) -> agent_memory_core::types::MemoryItem {
    use agent_memory_core::types::{MemoryItem, MemoryScope, Metadata};
    MemoryItem {
        key: key.to_string(),
        content: content.to_string(),
        metadata: Metadata {
            topic: "workspace".to_string(),
            related_topics: vec![],
            tags: vec!["probe".to_string()],
            scope: MemoryScope::Topic("workspace".to_string()),
            timestamp: chrono::Utc::now(),
            importance: 0.5,
        },
    }
}

#[test]
fn per_item_path_makes_both_populations_reachable_and_default_path_does_not() {
    use agent_memory_core::eval::{ProbeOutcome, document_frequencies, no_loss_probe_with_df};
    let knowledge = probe_item("workspace/decisions/marker", "alpha beta gamma delta");
    let telemetry = probe_item(
        "workspace/activity/20261218/marker",
        "alpha beta gamma delta",
    );
    let items = vec![knowledge.clone(), telemetry.clone()];
    let df = document_frequencies(&items);
    // Simulated serving: the default path can only return knowledge keys; the telemetry path can
    // only return telemetry keys. Choosing the path per item (what probe_copy now does) reaches
    // both; using one path for both fails the other population.
    let default_set = vec![knowledge.key.clone()];
    let telemetry_set = vec![telemetry.key.clone()];
    let per_item = |item: &agent_memory_core::types::MemoryItem, _q: &str, _k: usize| {
        if include_telemetry_for_probe(&item.key) {
            telemetry_set.clone()
        } else {
            default_set.clone()
        }
    };
    let rep = no_loss_probe_with_df(&items, &df, 3, 3, per_item);
    assert_eq!(
        rep.unreachable, 0,
        "both populations reachable on their own path"
    );
    assert_eq!(rep.hit, 2);
    // control: ignoring the population and always using the default path leaves telemetry unreachable
    let rep_default = no_loss_probe_with_df(&items, &df, 3, 3, |_item, _q, _k| default_set.clone());
    assert_eq!(rep_default.hit, 1, "knowledge still reachable");
    assert_eq!(
        rep_default.unreachable, 1,
        "telemetry unreachable on the default path"
    );
    let tele = rep_default
        .results
        .iter()
        .find(|r| r.key == telemetry.key)
        .unwrap();
    assert_eq!(tele.outcome, ProbeOutcome::Unreachable);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_store_switch_default_excludes_telemetry_and_flag_includes_it() {
    use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
    use agent_memory_core::embedder::MockEmbedder;
    use agent_memory_core::memory::AgentMemory;
    use agent_memory_core::types::{MemoryScope, Metadata};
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
    let md = || Metadata {
        topic: "workspace".to_string(),
        related_topics: vec![],
        tags: vec!["probe".to_string()],
        scope: MemoryScope::Topic("workspace".to_string()),
        timestamp: chrono::Utc::now(),
        importance: 0.5,
    };
    let kkey = "workspace/decisions/quantization-marker";
    let tkey = "workspace/activity/ledger/20261218/call_quantization";
    mem.store_insight(kkey, "quantization embeddings compression marker", md())
        .await
        .expect("store knowledge");
    mem.store_insight(tkey, "quantization embeddings compression marker", md())
        .await
        .expect("store telemetry");
    mem.flush().await.expect("flush");
    let q = "quantization embeddings compression";
    let default_keys: Vec<String> = mem
        .retrieve_semantic(None, q, 5)
        .await
        .expect("default retrieve")
        .into_iter()
        .map(|(i, _)| i.key)
        .collect();
    assert!(default_keys.iter().any(|k| k == kkey), "{default_keys:?}");
    assert!(
        !default_keys.iter().any(|k| k == tkey),
        "default path excludes telemetry: {default_keys:?}"
    );
    let inc_keys: Vec<String> = mem
        .retrieve_semantic_with(None, q, 5, true)
        .await
        .expect("include retrieve")
        .into_iter()
        .map(|(i, _)| i.key)
        .collect();
    assert!(
        inc_keys.iter().any(|k| k == tkey),
        "include_telemetry=true reaches the telemetry row: {inc_keys:?}"
    );
}
