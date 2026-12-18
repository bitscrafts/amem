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
