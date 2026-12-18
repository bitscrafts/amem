//! `amem job consolidate-health` — watches the last consolidation summary line.
//!
//! Port of `deploy/consolidate-health.sh`: the nightly pass writes ~20 counters to
//! `consolidation-summary.log` and nothing watched them. This reads the LAST non-empty line and
//! shouts when a counter moved the wrong way (absolute conditions) or against the recorded
//! baseline (> 3x). It never invents what the numbers SHOULD be:
//!   exit 0 healthy or baseline recorded · 1 ALERT · 2 could not evaluate.
//! `--baseline` records the baseline without alerting.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub struct Args {
    pub state_dir: Option<PathBuf>,
    pub baseline: bool,
}

fn now_utc() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn log_line(log: &Path, msg: &str) {
    if let Some(parent) = log.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
    {
        let _ = writeln!(f, "{} {msg}", now_utc());
    }
    eprintln!("{} {msg}", now_utc());
}

fn env_path(name: &str, default: PathBuf) -> PathBuf {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or(default)
}

/// Parse `key=value` tokens from a summary line; integer counters only (strings ignored).
pub fn parse_counters(line: &str) -> HashMap<String, u64> {
    let mut map = HashMap::new();
    for kv in line.split_whitespace() {
        if let Some((k, v)) = kv.split_once('=')
            && let Ok(n) = v.parse::<u64>()
        {
            map.insert(k.to_string(), n);
        }
    }
    map
}

/// spec-39 R4: parse `key=true|false` flags (the job writes JSON bools verbatim, e.g.
/// `llm_deadline_hit=false`), which `parse_counters` drops because they are not u64.
pub fn parse_flags(line: &str) -> HashMap<String, bool> {
    let mut map = HashMap::new();
    for kv in line.split_whitespace() {
        if let Some((k, v)) = kv.split_once('=')
            && let Ok(b) = v.parse::<bool>()
        {
            map.insert(k.to_string(), b);
        }
    }
    map
}

fn get(c: &HashMap<String, u64>, k: &str) -> Option<u64> {
    c.get(k).copied()
}

/// The absolute-conditions check, pure so it is testable without a store.
pub fn absolute_alerts(c: &HashMap<String, u64>) -> Vec<String> {
    let mut alerts = Vec::new();
    let llm = get(c, "llm_calls");
    let validated = get(c, "validated");
    let call_failures = get(c, "call_failures");
    let synth_failed = get(c, "merge_synth_failed");
    if let (Some(l), Some(v)) = (llm, validated)
        && l > 0
        && v == 0
    {
        alerts.push(format!(
            "FAILED PASS: llm_calls={l} but validated=0 — calls were made and none validated (the documented 'looks clean' shape)"
        ));
    }
    if let (Some(f), Some(l)) = (call_failures, llm)
        && f > 0
        && l > 0
        && f >= l
    {
        alerts.push(format!(
            "PROVIDER DOWN: call_failures={f} of llm_calls={l} — every call failed"
        ));
    }
    if let (Some(s), Some(v)) = (synth_failed, validated)
        && s > 0
        && v > 0
        && s > v
    {
        alerts.push(format!(
            "merge_synth_failed={s} exceeds validated={v} — the synthesis step is not converging"
        ));
    }
    alerts
}

fn read_baseline(path: &Path) -> HashMap<String, u64> {
    let mut map = HashMap::new();
    if let Ok(text) = std::fs::read_to_string(path) {
        for line in text.lines() {
            let line = line.trim();
            if let Some(kv) = line.strip_prefix("B_")
                && let Some((k, v)) = kv.split_once('=')
                && let Ok(n) = v.parse::<u64>()
            {
                map.insert(k.to_string(), n);
            }
        }
    }
    map
}

fn rel_alerts(c: &HashMap<String, u64>, base: &HashMap<String, u64>) -> Vec<String> {
    let mut alerts = Vec::new();
    for key in ["conflicts_false_positive", "lint_issues", "plans_held"] {
        let (Some(cur), Some(b)) = (get(c, key), base.get(key).copied()) else {
            continue;
        };
        if b >= 1 && cur > b * 3 {
            alerts.push(format!("{key} rose: {b} -> {cur} (> 3x baseline)"));
        }
    }
    alerts
}

fn write_baseline(path: &Path, c: &HashMap<String, u64>) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut f = std::fs::File::create(path)?;
    let fmt = |k: &str| get(c, k).map(|n| n.to_string()).unwrap_or_default();
    writeln!(
        f,
        "B_conflicts_false_positive={}",
        fmt("conflicts_false_positive")
    )?;
    writeln!(f, "B_lint_issues={}", fmt("lint_issues"))?;
    writeln!(f, "B_plans_held={}", fmt("plans_held"))?;
    writeln!(f, "B_validated={}", fmt("validated"))?;
    writeln!(f, "B_llm_calls={}", fmt("llm_calls"))?;
    Ok(())
}

pub fn run(args: Args) -> i32 {
    let state_dir = args
        .state_dir
        .unwrap_or_else(crate::metrics_append::default_state_dir);
    let summary = env_path(
        "AMEM_CONSOLIDATE_SUMMARY",
        state_dir.join("consolidation-summary.log"),
    );
    let baseline_path = env_path(
        "AMEM_CONSOLIDATE_BASELINE",
        state_dir.join("consolidate-health-baseline.env"),
    );
    let log = env_path(
        "AMEM_CONSOLIDATE_HEALTH_LOG",
        state_dir.join("consolidate-health.log"),
    );

    let text = match std::fs::read_to_string(&summary) {
        Ok(t) => t,
        Err(_) => {
            log_line(
                &log,
                &format!("ERROR: no consolidation summary at {}", summary.display()),
            );
            return 2;
        }
    };
    let line = match text.lines().rev().find(|l| !l.trim().is_empty()) {
        Some(l) => l.trim().to_string(),
        None => {
            log_line(&log, "ERROR: summary is empty");
            return 2;
        }
    };
    let c = parse_counters(&line);
    let flags = parse_flags(&line);
    let flag_show = |k: &str| {
        flags
            .get(k)
            .map(|b| b.to_string())
            .unwrap_or_else(|| "?".into())
    };
    let recognized = [
        "llm_calls",
        "llm_budget_skipped",
        "llm_deadline_hit",
        "validated",
        "call_failures",
        "unparseable",
        "rescored",
        "archived",
        "merged",
        "conflicts",
        "lint_issues",
    ];
    if !recognized.iter().any(|k| c.contains_key(*k)) {
        log_line(
            &log,
            &format!("ERROR: summary line has no recognizable counters; raw line follows: {line}"),
        );
        return 2;
    }

    let mut alerts = absolute_alerts(&c);
    let base = read_baseline(&baseline_path);
    if !base.is_empty() {
        alerts.extend(rel_alerts(&c, &base));
    }
    if let Err(e) = write_baseline(&baseline_path, &c) {
        log_line(&log, &format!("ERROR: could not write baseline: {e}"));
        return 2;
    }
    let show = |k: &str| {
        get(&c, k)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".into())
    };

    if args.baseline {
        log_line(
            &log,
            &format!(
                "baseline recorded (no alert): validated={} llm_calls={} false_pos={} lint={} plans_held={}",
                show("validated"),
                show("llm_calls"),
                show("conflicts_false_positive"),
                show("lint_issues"),
                show("plans_held")
            ),
        );
        return 0;
    }
    if alerts.is_empty() {
        log_line(
            &log,
            &format!(
                "ok: validated={} llm_calls={} false_pos={} lint={} plans_held={} synth_failed={} \
                 llm_budget_skipped={} llm_deadline_hit={}",
                show("validated"),
                show("llm_calls"),
                show("conflicts_false_positive"),
                show("lint_issues"),
                show("plans_held"),
                show("merge_synth_failed"),
                show("llm_budget_skipped"),
                flag_show("llm_deadline_hit")
            ),
        );
        return 0;
    }
    eprintln!("!! CONSOLIDATION HEALTH ALERT !!");
    for a in &alerts {
        eprintln!("  - {a}");
    }
    eprintln!("  full summary line:");
    eprintln!("    {line}");
    log_line(
        &log,
        &format!("ALERT ({}): {}", alerts.len(), alerts.join("; ")),
    );
    1
}

#[cfg(test)]
#[path = "consolidate_health_tests.rs"]
mod tests;
