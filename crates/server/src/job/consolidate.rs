//! `amem job consolidate` — the nightly consolidation driver in the binary.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

pub const DEFAULT_OPTS: &str =
    r#"{"rescore_importance":true,"infer_types":true,"archive_grace_days":365,"synthesise":true}"#;
pub const DEFAULT_LLM_MAX_CALLS: usize = 150;
pub const DEFAULT_LLM_DEADLINE_SECS: u64 = 1200;
const DEFAULT_KEEP: usize = 4;
const DEFAULT_ERROR_BODY_KEEP: usize = 10;
const LOG_NAME: &str = "consolidation.log";
const SUMMARY_NAME: &str = "consolidation-summary.log";
const ERROR_PREFIX: &str = "consolidate-error-";

/// Arguments of `amem job consolidate` (flattened by the caller).
pub struct Args {
    pub url: String,
    pub token: Option<String>,
    pub state_dir: Option<PathBuf>,
}

fn now_utc() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn stamp_file() -> String {
    chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string()
}

fn append_line(path: &Path, line: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(f, "{line}")
}

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(default)
}

/// The bearer token: flag/env `AGENT_MEMORY_TOKEN`, then `AGENT_MEMORY_BEARER_TOKEN`,
/// then the bearer env file (`AMEM_BEARER_ENV` or `~/.config/amem/bearer.env`).
pub fn resolve_token(arg: Option<&str>) -> Option<String> {
    if let Some(t) = arg.map(str::trim).filter(|t| !t.is_empty()) {
        return Some(t.to_string());
    }
    if let Ok(t) = std::env::var("AGENT_MEMORY_BEARER_TOKEN") {
        let t = t.trim().trim_matches('"').trim_matches('\'').to_string();
        if !t.is_empty() {
            return Some(t);
        }
    }
    let path = std::env::var("AMEM_BEARER_ENV").unwrap_or_else(|_| {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
        format!("{home}/.config/amem/bearer.env")
    });
    let text = std::fs::read_to_string(path).ok()?;
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("AGENT_MEMORY_BEARER_TOKEN=") {
            let v = rest.trim().trim_matches('"').trim_matches('\'');
            if !v.is_empty() {
                return Some(v.to_string());
            }
        } else if !line.is_empty() && !line.starts_with('#') && !line.contains('=') {
            return Some(line.trim_matches('"').trim_matches('\'').to_string());
        }
    }
    None
}

fn rotate(base: &Path, keep: usize) {
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;
    if !base.is_file() {
        return;
    }
    let name = base.file_name().and_then(|n| n.to_str()).unwrap_or("log");
    let dir = base.parent().unwrap_or_else(|| Path::new("."));
    let mut generations: Vec<(usize, PathBuf)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let fname = e.file_name().to_string_lossy().to_string();
            if let Some(rest) = fname.strip_prefix(&format!("{name}."))
                && let Some(num) = rest.strip_suffix(".gz")
                && let Ok(n) = num.parse::<usize>()
            {
                generations.push((n, e.path()));
            }
        }
    }
    for (n, path) in &generations {
        if *n > keep {
            let _ = std::fs::remove_file(path);
        }
    }
    for n in (1..keep).rev() {
        let from = dir.join(format!("{name}.{n}.gz"));
        let to = dir.join(format!("{name}.{}.gz", n + 1));
        if from.is_file() {
            let _ = std::fs::rename(&from, &to);
        }
    }
    let Ok(data) = std::fs::read(base) else {
        return;
    };
    let target = dir.join(format!("{name}.1.gz"));
    let Ok(out) = std::fs::File::create(&target) else {
        return;
    };
    let mut enc = GzEncoder::new(out, Compression::default());
    if enc.write_all(&data).is_ok() && enc.finish().is_ok() {
        let _ = std::fs::remove_file(base);
    }
}

fn prune_error_bodies(state_dir: &Path, summary: &Path, keep: usize) {
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(state_dir) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with(ERROR_PREFIX) && name.ends_with(".body") {
                let mtime = e
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                files.push((mtime, e.path()));
            }
        }
    }
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    for (_, path) in files.iter().skip(keep) {
        if std::fs::remove_file(path).is_ok() {
            let _ = append_line(
                summary,
                &format!(
                    "{} INFO: pruned old error body {} (retention={keep})",
                    now_utc(),
                    path.display()
                ),
            );
        } else {
            eprintln!("warning: failed to prune old error body {}", path.display());
        }
    }
}

#[cfg(unix)]
fn chmod_600(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}
#[cfg(not(unix))]
fn chmod_600(_path: &Path) {}

fn status_text(res: &Result<reqwest::Response, reqwest::Error>) -> String {
    match res {
        Ok(r) => r.status().as_u16().to_string(),
        Err(_) => "000".to_string(),
    }
}

fn push_field(parts: &mut Vec<String>, k: &str, v: Option<&Value>) {
    if let Some(v) = v
        && !v.is_null()
    {
        parts.push(format!("{k}={v}"));
    }
}

/// DEF-052 pure helper: merge the job's LLM budget defaults into the request options without
/// overriding an explicit value from `AMEM_CONSOLIDATE_OPTS`.
pub fn with_llm_budget_defaults(
    mut opts: Value,
    max_calls_env: Option<&str>,
    deadline_env: Option<&str>,
) -> Value {
    let max_calls: usize = max_calls_env
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(DEFAULT_LLM_MAX_CALLS);
    let deadline: u64 = deadline_env
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(DEFAULT_LLM_DEADLINE_SECS);
    if let Some(obj) = opts.as_object_mut() {
        obj.entry("llm_max_calls".to_string())
            .or_insert(Value::from(max_calls));
        obj.entry("llm_deadline_secs".to_string())
            .or_insert(Value::from(deadline));
    }
    opts
}

fn summary_fields(report: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    push_field(&mut parts, "live", report.get("live_items"));
    for (k, j) in [
        ("rescored", "memories_rescored"),
        ("typed", "memories_typed"),
        ("pinned_skipped", "memories_pinned_skipped"),
        ("archived", "memories_archived"),
        ("hard_deleted", "memories_hard_deleted"),
        ("merged", "duplicates_merged"),
        ("sem_merged", "semantic_duplicates_merged"),
        ("conflicts", "conflicts_detected"),
        ("validated", "conflicts_validated"),
        ("pairs_sent", "validation_pairs_sent"),
        ("call_failures", "validation_call_failures"),
        ("unparseable", "validation_unparseable"),
        ("false_pos", "conflicts_false_positive"),
        ("plans_merged", "plans_merged"),
        ("plans_unrecognized", "plans_unrecognized"),
        ("plans_held", "plans_not_auto_applicable"),
        ("plans_inbox", "plans_held_inbox"),
        ("merge_synth_failed", "plans_merge_synthesis_failed"),
        ("llm_calls", "llm_calls_made"),
        ("llm_budget_skipped", "llm_budget_skipped"),
        ("llm_deadline_hit", "llm_deadline_hit"),
        ("candidates", "conflict_candidates_evaluated"),
        ("capped", "conflict_candidates_capped"),
        ("lane_overflow", "conflict_candidates_overflow"),
    ] {
        push_field(&mut parts, k, report.get(j));
    }
    let lint = report
        .get("lint_issues")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    parts.push(format!("lint_issues={lint}"));
    let synth = report.get("synthesis").cloned().unwrap_or(Value::Null);
    let rejected: Option<i64> = {
        let keys = ["rejected_citations", "rejected_depth", "rejected_content"];
        let vals: Vec<i64> = keys
            .iter()
            .filter_map(|k| synth.get(*k).and_then(|v| v.as_i64()))
            .collect();
        (!vals.is_empty()).then_some(vals.iter().sum())
    };
    for (k, j) in [
        ("synth_written", "written"),
        ("synth_attempted", "attempted"),
        ("synth_declined", "declined"),
        ("synth_call_failures", "call_failures"),
        ("synth_unparseable", "unparseable"),
    ] {
        push_field(&mut parts, k, synth.get(j));
    }
    if let Some(r) = rejected {
        parts.push(format!("synth_rejected={r}"));
    }
    for (k, j) in [
        ("synth_write_failures", "write_failures"),
        ("synth_deferred", "clusters_deferred"),
        ("synth_existing", "skipped_existing"),
    ] {
        push_field(&mut parts, k, synth.get(j));
    }
    let ev = report.get("eviction").cloned().unwrap_or(Value::Null);
    for (k, j) in [
        ("evict_candidates", "candidates"),
        ("evicted", "evicted"),
        ("evict_attempted", "attempted"),
        ("evict_unproven", "unproven"),
        ("evict_condense_failures", "condense_failures"),
        ("evict_skipped_live_key", "skipped_live_key"),
        ("evict_deferred", "deferred"),
    ] {
        push_field(&mut parts, k, ev.get(j));
    }
    push_field(
        &mut parts,
        "condensations_excluded",
        report.get("condensations_excluded"),
    );
    push_field(
        &mut parts,
        "archive_overwrites",
        report.get("archive_overwrites"),
    );
    parts.join(" ")
}

/// Run the consolidation job. Exit codes mirror the retired script:
/// 0 ok · 1 service unreachable · 2 POST failed or non-JSON body.
pub async fn run(args: Args) -> i32 {
    let state_dir = args
        .state_dir
        .clone()
        .unwrap_or_else(crate::metrics_append::default_state_dir);
    if std::fs::create_dir_all(&state_dir).is_err() {
        eprintln!("cannot create state dir {}", state_dir.display());
        return 2;
    }
    let log = state_dir.join(LOG_NAME);
    let summary = state_dir.join(SUMMARY_NAME);
    let keep = env_usize("AMEM_CONSOLIDATE_KEEP", DEFAULT_KEEP);
    let error_keep = env_usize("AMEM_CONSOLIDATE_ERROR_KEEP", DEFAULT_ERROR_BODY_KEEP);
    rotate(&log, keep);
    rotate(&summary, keep);

    let opts_env =
        std::env::var("AMEM_CONSOLIDATE_OPTS").unwrap_or_else(|_| DEFAULT_OPTS.to_string());
    let opts_val: Value = match serde_json::from_str(&opts_env) {
        Ok(v) => v,
        Err(_) => {
            let _ = append_line(
                &summary,
                &format!("{} ERROR: AMEM_CONSOLIDATE_OPTS is not JSON", now_utc()),
            );
            eprintln!("AMEM_CONSOLIDATE_OPTS is not valid JSON; consolidation NOT attempted");
            return 2;
        }
    };
    // DEF-052: bound the nightly LLM pass so it finishes before the 1800 s POST timeout.
    let opts = with_llm_budget_defaults(
        opts_val,
        std::env::var("AMEM_CONSOLIDATE_LLM_MAX_CALLS")
            .ok()
            .as_deref(),
        std::env::var("AMEM_CONSOLIDATE_LLM_DEADLINE_SECS")
            .ok()
            .as_deref(),
    )
    .to_string();
    let url = args.url.trim_end_matches('/').to_string();
    let token = resolve_token(args.token.as_deref());
    let mut headers = reqwest::header::HeaderMap::new();
    if let Some(t) = &token
        && let Ok(v) = reqwest::header::HeaderValue::from_str(&format!("Bearer {t}"))
    {
        headers.insert(reqwest::header::AUTHORIZATION, v);
    }
    let health_client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let health = health_client
        .get(format!("{url}/v1/health"))
        .headers(headers.clone())
        .send()
        .await;
    let code = status_text(&health);
    if code != "200" {
        let _ = append_line(
            &summary,
            &format!(
                "{} ERROR: amem unreachable at {url} (health={code}); consolidation NOT attempted",
                now_utc()
            ),
        );
        eprintln!("amem unreachable at {url} (health={code})");
        return 1;
    }

    let post_client = reqwest::Client::builder()
        .timeout(Duration::from_secs(1800))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let post = post_client
        .post(format!("{url}/v1/memory/consolidate"))
        .headers(headers)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(opts.clone())
        .send()
        .await;
    let http = status_text(&post);
    let body = match post {
        Ok(resp) => resp.text().await.unwrap_or_default(),
        Err(_) => String::new(),
    };
    if http != "200" {
        let errfile = state_dir.join(format!(
            "{ERROR_PREFIX}{}-{}.body",
            stamp_file(),
            std::process::id()
        ));
        let preserved = std::fs::write(&errfile, body.as_bytes()).is_ok();
        if preserved {
            chmod_600(&errfile);
            prune_error_bodies(&state_dir, &summary, error_keep);
            let _ = append_line(
                &summary,
                &format!(
                    "{} ERROR: consolidate HTTP {http} (opts={opts}); body preserved at {}",
                    now_utc(),
                    errfile.display()
                ),
            );
            eprintln!(
                "consolidate failed: HTTP {http}; body preserved at {}",
                errfile.display()
            );
        } else {
            let _ = append_line(
                &summary,
                &format!(
                    "{} ERROR: consolidate HTTP {http} (opts={opts}); FAILED to preserve response body",
                    now_utc()
                ),
            );
            eprintln!("consolidate failed: HTTP {http}; FAILED to preserve response body");
        }
        return 2;
    }
    let report: Value = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(_) => {
            let _ = append_line(
                &summary,
                &format!(
                    "{} ERROR: consolidate returned non-JSON body (HTTP 200)",
                    now_utc()
                ),
            );
            eprintln!("consolidate returned non-JSON body");
            return 2;
        }
    };
    if let Ok(compact) = serde_json::to_string(&report) {
        let _ = append_line(&log, &compact);
    }
    let line = summary_fields(&report);
    let _ = append_line(&summary, &format!("{} {line}", now_utc()));
    println!("summary: {line}");
    println!("consolidation ok (HTTP 200); log={}", log.display());
    0
}

#[cfg(test)]
#[path = "consolidate_tests.rs"]
mod tests;
