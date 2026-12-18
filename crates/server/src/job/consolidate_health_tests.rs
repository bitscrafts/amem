//! Tests for `amem job consolidate-health`: healthy, failed-pass, provider-down, 3x baseline,
//! missing/unparsable summary, and --baseline suppression.

use super::*;

fn dir_with_summary(line: &str) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("consolidation-summary.log"),
        format!("{line}\n"),
    )
    .unwrap();
    tmp
}

#[test]
fn first_run_with_healthy_counters_exits_0_and_writes_baseline() {
    let tmp = dir_with_summary(
        "2026-12-18T05:10:00Z live=10 rescored=5 validated=3 llm_calls=2 lint_issues=0 plans_held=1 conflicts_false_positive=0 merge_synth_failed=0",
    );
    let code = run(Args {
        state_dir: Some(tmp.path().to_path_buf()),
        baseline: false,
    });
    assert_eq!(code, 0);
    let base = std::fs::read_to_string(tmp.path().join("consolidate-health-baseline.env")).unwrap();
    assert!(base.contains("B_validated=3"), "{base}");
    assert!(base.contains("B_llm_calls=2"), "{base}");
    let log = std::fs::read_to_string(tmp.path().join("consolidate-health.log")).unwrap();
    assert!(log.contains("ok: validated=3"), "{log}");
}

#[test]
fn llm_calls_with_zero_validated_is_a_failed_pass_alert() {
    let tmp = dir_with_summary("2026-12-18T05:10:00Z validated=0 llm_calls=3 lint_issues=0");
    let code = run(Args {
        state_dir: Some(tmp.path().to_path_buf()),
        baseline: false,
    });
    assert_eq!(code, 1);
    let log = std::fs::read_to_string(tmp.path().join("consolidate-health.log")).unwrap();
    assert!(log.contains("ALERT (1): FAILED PASS"), "{log}");
}

#[test]
fn every_llm_call_failing_is_provider_down() {
    let tmp = dir_with_summary(
        "2026-12-18T05:10:00Z validated=1 llm_calls=2 call_failures=2 lint_issues=0",
    );
    let code = run(Args {
        state_dir: Some(tmp.path().to_path_buf()),
        baseline: false,
    });
    assert_eq!(code, 1);
    let log = std::fs::read_to_string(tmp.path().join("consolidate-health.log")).unwrap();
    assert!(log.contains("PROVIDER DOWN"), "{log}");
}

#[test]
fn baseline_tripling_is_an_alert_and_a_noop_is_not() {
    let tmp = dir_with_summary(
        "2026-12-18T05:10:00Z validated=2 llm_calls=1 lint_issues=6 plans_held=1 conflicts_false_positive=0",
    );
    std::fs::write(
        tmp.path().join("consolidate-health-baseline.env"),
        "B_conflicts_false_positive=0\nB_lint_issues=2\nB_plans_held=1\nB_validated=2\nB_llm_calls=1\n",
    )
    .unwrap();
    // 6 == 3 * 2, not > 3x: healthy.
    assert_eq!(
        run(Args {
            state_dir: Some(tmp.path().to_path_buf()),
            baseline: false
        }),
        0
    );
    std::fs::write(tmp.path().join("consolidation-summary.log"), "2026-12-18T05:10:00Z validated=2 llm_calls=1 lint_issues=7 plans_held=1 conflicts_false_positive=0\n").unwrap();
    std::fs::write(
        tmp.path().join("consolidate-health-baseline.env"),
        "B_conflicts_false_positive=0\nB_lint_issues=2\nB_plans_held=1\nB_validated=2\nB_llm_calls=1\n",
    )
    .unwrap();
    assert_eq!(
        run(Args {
            state_dir: Some(tmp.path().to_path_buf()),
            baseline: false
        }),
        1
    );
}

#[test]
fn missing_or_unparsable_summary_is_exit_2() {
    let tmp = tempfile::tempdir().unwrap();
    assert_eq!(
        run(Args {
            state_dir: Some(tmp.path().to_path_buf()),
            baseline: false
        }),
        2
    );
    std::fs::write(
        tmp.path().join("consolidation-summary.log"),
        "utter nonsense line\n",
    )
    .unwrap();
    assert_eq!(
        run(Args {
            state_dir: Some(tmp.path().to_path_buf()),
            baseline: false
        }),
        2
    );
}

#[test]
fn baseline_flag_records_without_alerting() {
    let tmp = dir_with_summary("2026-12-18T05:10:00Z validated=0 llm_calls=3 lint_issues=0");
    let code = run(Args {
        state_dir: Some(tmp.path().to_path_buf()),
        baseline: true,
    });
    assert_eq!(code, 0);
    let log = std::fs::read_to_string(tmp.path().join("consolidate-health.log")).unwrap();
    assert!(log.contains("baseline recorded (no alert)"), "{log}");
    assert!(!log.contains("ALERT"));
}

#[test]
fn consolidate_health_accepts_summary_with_llm_budget_counters() {
    let tmp = dir_with_summary(
        "2026-12-18T05:10:00Z validated=3 llm_calls=2 llm_budget_skipped=3 llm_deadline_hit=1 lint_issues=0",
    );
    let code = run(Args {
        state_dir: Some(tmp.path().to_path_buf()),
        baseline: false,
    });
    assert_eq!(
        code, 0,
        "a budget/deadline hit is visible in the counters, not an alert"
    );
    let log = std::fs::read_to_string(tmp.path().join("consolidate-health.log")).unwrap();
    assert!(log.contains("ok: validated=3"), "{log}");
}

#[test]
fn parse_flags_reads_the_real_job_booleans() {
    let line = "live=10 validated=3 llm_calls=4 llm_budget_skipped=2 llm_deadline_hit=false";
    let flags = parse_flags(line);
    assert_eq!(flags.get("llm_deadline_hit"), Some(&false));
    assert_eq!(
        flags.get("llm_budget_skipped"),
        None,
        "numbers are counters, not flags"
    );
    let flags_true = parse_flags("validated=1 llm_deadline_hit=true");
    assert_eq!(flags_true.get("llm_deadline_hit"), Some(&true));
    // control: parse_counters drops bools, which is why parse_flags exists
    let counters = parse_counters(line);
    assert!(counters.contains_key("llm_budget_skipped"));
    assert!(!counters.contains_key("llm_deadline_hit"));
    assert_eq!(flags.get("llm_deadline_hit"), Some(&false));
}
