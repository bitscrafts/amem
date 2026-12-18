//! Tests for `amem job consolidate`: success path, rotation, error-body retention,
//! transport failure (HTTP 000) and the parse contract.

use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Clone)]
enum Reply {
    Json(u16, String),
    Drop,
}

/// Minimal HTTP/1.1 server: answers the first `health` request with 200 and each
/// following POST with `post_reply`, then shuts down.
async fn spawn_service(post_reply: Reply, health: u16) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let mut served = 0u8;
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = vec![0u8; 65536];
            let _ = stream.read(&mut buf).await;
            let req = String::from_utf8_lossy(&buf).to_string();
            let is_post = req.starts_with("POST");
            served += 1;
            if !is_post {
                let body = "{}";
                let resp = format!(
                    "HTTP/1.1 {health} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
                continue;
            }
            match &post_reply {
                Reply::Drop => {
                    // Accepts then closes without a response: curl's 000 / reqwest transport error.
                    drop(stream);
                }
                Reply::Json(code, body) => {
                    let resp = format!(
                        "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                }
            }
            if served >= 2 {
                break;
            }
        }
    });
    format!("http://{addr}")
}

fn args(url: String, dir: &std::path::Path) -> Args {
    Args {
        url,
        token: None,
        state_dir: Some(dir.to_path_buf()),
    }
}

const REPORT: &str = r#"{"live_items":120,"memories_rescored":5,"memories_typed":3,"memories_pinned_skipped":1,"memories_archived":2,"memories_hard_deleted":0,"duplicates_merged":4,"semantic_duplicates_merged":1,"conflicts_detected":2,"conflicts_validated":1,"validation_pairs_sent":3,"validation_call_failures":1,"validation_unparseable":0,"conflicts_false_positive":1,"plans_merged":2,"plans_unrecognized":0,"plans_not_auto_applicable":0,"plans_held_inbox":1,"plans_merge_synthesis_failed":0,"llm_calls_made":9,"conflict_candidates_evaluated":10,"conflict_candidates_capped":0,"conflict_candidates_overflow":0,"lint_issues":[{"a":1}],"synthesis":{"written":2,"attempted":4,"declined":1,"call_failures":0,"unparseable":0,"rejected_citations":1,"rejected_depth":2,"rejected_content":3,"write_failures":0,"clusters_deferred":1,"skipped_existing":2},"eviction":{"candidates":0,"evicted":0,"attempted":0,"unproven":0,"condense_failures":0,"skipped_live_key":0,"deferred":0},"condensations_excluded":1,"archive_overwrites":0}"#;

#[tokio::test]
async fn success_appends_jsonl_summary_and_rotates_previous_log() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    std::fs::write(dir.join("consolidation.log"), "OLD-ENTRY\n").unwrap();
    std::fs::write(dir.join("consolidation-summary.log"), "OLD-SUMMARY\n").unwrap();
    let url = spawn_service(Reply::Json(200, REPORT.to_string()), 200).await;
    let code = run(args(url, dir)).await;
    assert_eq!(code, 0);
    // Previous log rotated to .1.gz, new log holds the compact one-line JSON record.
    assert!(dir.join("consolidation.log.1.gz").is_file());
    let log = std::fs::read_to_string(dir.join("consolidation.log")).unwrap();
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines.len(), 1);
    let parsed: Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(parsed["duplicates_merged"], 4);
    // Summary carries the counters, the lint count and the G13 synthesis sum.
    let summary = std::fs::read_to_string(dir.join("consolidation-summary.log")).unwrap();
    let last = summary.lines().last().unwrap();
    assert!(last.contains("live=120"), "summary: {last}");
    assert!(last.contains("merged=4"), "summary: {last}");
    assert!(last.contains("lint_issues=1"), "summary: {last}");
    assert!(last.contains("synth_rejected=6"), "summary: {last}");
    assert!(last.contains("archive_overwrites=0"), "summary: {last}");
    // Previous summary rotated too.
    let gz = std::fs::read(dir.join("consolidation-summary.log.1.gz")).unwrap();
    assert!(!gz.is_empty());
}

#[tokio::test]
async fn post_failure_preserves_body_prunes_to_ten_and_exits_2() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for i in 0..12 {
        let p = dir.join(format!(
            "consolidate-error-20261201T0000{:02}Z-1.body",
            i % 60
        ));
        std::fs::write(p, "old").unwrap();
        tokio::time::sleep(Duration::from_millis(8)).await;
    }
    let url = spawn_service(Reply::Json(500, "boom".to_string()), 200).await;
    let code = run(args(url, dir)).await;
    assert_eq!(code, 2);
    let mut bodies: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("consolidate-error-")
        })
        .collect();
    bodies.sort_by_key(|e| e.metadata().unwrap().modified().unwrap());
    assert_eq!(bodies.len(), 10, "retention must keep the newest 10");
    let newest = std::fs::read_to_string(bodies.last().unwrap().path()).unwrap();
    assert_eq!(newest, "boom");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = bodies
            .last()
            .unwrap()
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
    let summary = std::fs::read_to_string(dir.join("consolidation-summary.log")).unwrap();
    let last = summary.lines().last().unwrap();
    assert!(last.contains("ERROR: consolidate HTTP 500"), "last: {last}");
    assert!(
        summary.contains("INFO: pruned old error body"),
        "prune must log"
    );
    // Prune lines precede the ERROR line, so tail -1 stays the ERROR.
    assert!(last.contains("body preserved at"));
}

#[tokio::test]
async fn transport_failure_reports_http_000_and_exits_2() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let url = spawn_service(Reply::Drop, 200).await;
    let code = run(args(url, dir)).await;
    assert_eq!(code, 2);
    let summary = std::fs::read_to_string(dir.join("consolidation-summary.log")).unwrap();
    let last = summary.lines().last().unwrap();
    assert!(last.contains("HTTP 000 "), "must report single 000: {last}");
    assert!(
        !last.contains("000000"),
        "never the script's double-000 form: {last}"
    );
    let errs: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".body"))
        .collect();
    assert_eq!(errs.len(), 1, "an empty error body is still preserved");
    assert_eq!(std::fs::metadata(errs[0].path()).unwrap().len(), 0);
}

#[tokio::test]
async fn unreachable_health_exits_1_without_posting() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let url = spawn_service(Reply::Json(200, REPORT.to_string()), 503).await;
    let code = run(args(url, dir)).await;
    assert_eq!(code, 1);
    let summary = std::fs::read_to_string(dir.join("consolidation-summary.log")).unwrap();
    let last = summary.lines().last().unwrap();
    assert!(last.contains("ERROR: amem unreachable"), "last: {last}");
    assert!(last.contains("health=503"), "last: {last}");
    assert!(!dir.join("consolidation.log").exists());
}

#[tokio::test]
async fn non_json_200_exits_2() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let url = spawn_service(Reply::Json(200, "not json".to_string()), 200).await;
    let code = run(args(url, dir)).await;
    assert_eq!(code, 2);
    let summary = std::fs::read_to_string(dir.join("consolidation-summary.log")).unwrap();
    let last = summary.lines().last().unwrap();
    assert!(last.contains("non-JSON body"), "last: {last}");
}

#[test]
fn job_consolidate_parses_without_a_data_dir() {
    use clap::Parser;
    let cfg = crate::config::ServerConfig::try_parse_from(["amem", "job", "consolidate"])
        .expect("a job must not require --data-dir");
    assert!(cfg.data_dir.is_none());
    assert!(
        matches!(
            cfg.command,
            Some(crate::config::Command::Job {
                action: crate::job::JobAction::Consolidate { .. }
            })
        ),
        "unexpected: {:?}",
        cfg.command
    );
}

#[test]
fn resolve_token_prefers_the_argument() {
    assert_eq!(resolve_token(Some(" abc ")).as_deref(), Some("abc"));
}

#[test]
fn job_defaults_set_llm_budget_without_overriding_explicit_opts() {
    use serde_json::json;
    // absent -> defaults injected (150 calls, 1200 s deadline)
    let v = with_llm_budget_defaults(json!({"synthesise": true}), None, None);
    assert_eq!(v["llm_max_calls"], json!(DEFAULT_LLM_MAX_CALLS));
    assert_eq!(v["llm_deadline_secs"], json!(DEFAULT_LLM_DEADLINE_SECS));
    // env overrides the defaults
    let v = with_llm_budget_defaults(json!({}), Some("7"), Some("60"));
    assert_eq!(v["llm_max_calls"], json!(7));
    assert_eq!(v["llm_deadline_secs"], json!(60));
    // explicit values in AMEM_CONSOLIDATE_OPTS win over env and defaults
    let v = with_llm_budget_defaults(
        json!({"llm_max_calls": 0, "llm_deadline_secs": 5}),
        Some("99"),
        Some("999"),
    );
    assert_eq!(v["llm_max_calls"], json!(0));
    assert_eq!(v["llm_deadline_secs"], json!(5));
}
