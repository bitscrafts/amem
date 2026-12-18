//! B3 (OPS-039): the `/v1/health` maintenance block — did the scheduled jobs actually run, and
//! did they succeed? Reads the last entry of each job's own state log (never runs anything) and
//! reports per-check `ok` + age + stale, plus a roll-up `ok` and the list of issues.
//!
//! A red job must be visible where the agent and the operator already look. State dir:
//! `AMEM_STATE_DIR` or `$HOME/.local/state/amem`. When the directory is absent (tests, a fresh
//! box) `available=false` and the block never turns health red.

use chrono::{DateTime, Utc};
use serde::Serialize;

const CHECK_FILES: &[(&str, &str)] = &[
    ("consolidate", "consolidation-summary.log"),
    ("no_loss_gate", "no-loss-gate-summary.log"),
    ("backup", "backup.log"),
    ("consolidate_health", "consolidate-health.log"),
    ("code_refresh", "code-refresh.log"),
];

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct MaintenanceCheck {
    pub name: &'static str,
    pub file: &'static str,
    pub ok: bool,
    pub stale: bool,
    pub age_seconds: Option<u64>,
    pub last_at: Option<String>,
    pub detail: String,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct MaintenanceReport {
    pub available: bool,
    pub ok: bool,
    pub state_dir: String,
    pub issues: Vec<String>,
    pub checks: Vec<MaintenanceCheck>,
}

fn state_dir() -> std::path::PathBuf {
    if let Some(v) = std::env::var_os("AMEM_STATE_DIR").filter(|v| !v.is_empty()) {
        return std::path::PathBuf::from(v);
    }
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_default();
    home.join(".local/state/amem")
}

fn stale_secs(name: &str) -> u64 {
    match name {
        "code_refresh" => 15 * 60,
        "consolidate" | "no_loss_gate" | "backup" | "consolidate_health" => 26 * 3600,
        _ => 26 * 3600,
    }
}

/// Parse an RFC3339 timestamp from the head of a log line.
fn head_timestamp(line: &str) -> Option<DateTime<Utc>> {
    let tok = line.split_whitespace().next()?;
    DateTime::parse_from_rfc3339(tok)
        .ok()
        .map(|d| d.with_timezone(&Utc))
}

/// Classify the last entry of one job's log. `lines` are the non-empty tail lines, oldest first.
fn classify(name: &str, lines: &[String]) -> (bool, Option<String>, Option<DateTime<Utc>>, String) {
    let last = match lines.last() {
        Some(l) => l,
        None => return (false, None, None, "log is empty".into()),
    };
    match name {
        "backup" => {
            // The job appends `pruned ...` AFTER `verify ok`, so scan back for the status line.
            for l in lines.iter().rev() {
                if l.contains("ERROR") {
                    return (false, Some(l.clone()), head_timestamp(l), l.clone());
                }
                if l.contains("verify ok") || l.contains("backup ok") {
                    return (true, Some(l.clone()), head_timestamp(l), l.clone());
                }
            }
            (
                false,
                Some(last.clone()),
                head_timestamp(last),
                format!("no status token: {last}"),
            )
        }
        "code_refresh" => {
            let tail = &lines[lines.len().saturating_sub(50)..];
            if let Some(bad) = tail
                .iter()
                .rev()
                .find(|l| l.contains("ERROR") || l.contains("rc=1"))
            {
                return (false, Some(bad.clone()), head_timestamp(bad), bad.clone());
            }
            let ok_line = tail.iter().rev().find(|l| l.contains("rc=0"));
            match ok_line {
                Some(l) => (true, Some(l.clone()), head_timestamp(l), "rc=0".into()),
                None => (
                    false,
                    Some(last.clone()),
                    head_timestamp(last),
                    format!("no rc=0 line: {last}"),
                ),
            }
        }
        "consolidate" => {
            if last.contains("ERROR") {
                (
                    false,
                    Some(last.clone()),
                    head_timestamp(last),
                    last.clone(),
                )
            } else if ["llm_calls=", "rescored=", "archived=", "merged="]
                .iter()
                .any(|k| last.contains(k))
            {
                (
                    true,
                    Some(last.clone()),
                    head_timestamp(last),
                    "counters".into(),
                )
            } else {
                (
                    false,
                    Some(last.clone()),
                    head_timestamp(last),
                    format!("unrecognized line: {last}"),
                )
            }
        }
        "no_loss_gate" => {
            if last.contains("REGRESSION") || last.contains("ERROR") {
                (
                    false,
                    Some(last.clone()),
                    head_timestamp(last),
                    last.clone(),
                )
            } else if last.contains("PASSED") || last.contains(" ok ") || last.contains("PASS") {
                (
                    true,
                    Some(last.clone()),
                    head_timestamp(last),
                    "PASSED".into(),
                )
            } else {
                (
                    false,
                    Some(last.clone()),
                    head_timestamp(last),
                    format!("unrecognized line: {last}"),
                )
            }
        }
        "consolidate_health" => {
            if last.contains("ERROR") {
                (
                    false,
                    Some(last.clone()),
                    head_timestamp(last),
                    last.clone(),
                )
            } else if last.contains("ok: validated=") || last.contains("baseline recorded") {
                (true, Some(last.clone()), head_timestamp(last), "ok".into())
            } else {
                (
                    false,
                    Some(last.clone()),
                    head_timestamp(last),
                    format!("unrecognized line: {last}"),
                )
            }
        }
        _ => (
            false,
            Some(last.clone()),
            head_timestamp(last),
            "unknown check".into(),
        ),
    }
}

/// Read the state logs and build the maintenance report. `now` is injected for tests.
pub fn maintenance_report_at(dir: &std::path::Path, now: DateTime<Utc>) -> MaintenanceReport {
    if !dir.is_dir() {
        return MaintenanceReport {
            available: false,
            ok: true,
            state_dir: dir.display().to_string(),
            issues: vec![],
            checks: vec![],
        };
    }
    let mut checks = Vec::new();
    let mut issues = Vec::new();
    for (name, file) in CHECK_FILES {
        let path = dir.join(file);
        let content = match std::fs::read_to_string(&path) {
            Ok(c) => c,
            Err(e) => {
                checks.push(MaintenanceCheck {
                    name,
                    file,
                    ok: false,
                    stale: false,
                    age_seconds: None,
                    last_at: None,
                    detail: format!("missing or unreadable: {e}"),
                });
                issues.push(format!("{name}: missing/unreadable ({file})"));
                continue;
            }
        };
        let lines: Vec<String> = content
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        let (ok, last_at_txt, parsed_ts, detail) = classify(name, &lines);
        // code-refresh lines carry no timestamp: fall back to the file's mtime for staleness.
        let ts = parsed_ts.or_else(|| {
            std::fs::metadata(&path)
                .ok()
                .and_then(|m| m.modified().ok())
                .map(DateTime::<Utc>::from)
        });
        let age = ts.map(|t| (now - t).num_seconds().max(0) as u64);
        let limit = stale_secs(name);
        let stale = age.map(|a| a > limit).unwrap_or(true);
        if !ok {
            issues.push(format!("{name}: last run failed — {detail}"));
        } else if stale {
            issues.push(format!(
                "{name}: stale (age {}s > {}s)",
                age.unwrap_or(0),
                limit
            ));
        }
        checks.push(MaintenanceCheck {
            name,
            file,
            ok,
            stale,
            age_seconds: age,
            last_at: parsed_ts.map(|t| t.to_rfc3339()).or(last_at_txt),
            detail,
        });
    }
    let ok = issues.is_empty();
    MaintenanceReport {
        available: true,
        ok,
        state_dir: dir.display().to_string(),
        issues,
        checks,
    }
}

pub fn maintenance_report() -> MaintenanceReport {
    maintenance_report_at(&state_dir(), Utc::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn good_line(name: &str, ts: &str) -> String {
        match name {
            "consolidate" => {
                format!("{ts} consolidate ok: llm_calls=0 rescored=3 archived=0 merged=0")
            }
            "no_loss_gate" => format!(
                "{ts} no-loss gate PASSED: unreachable_rate=0.01 knowledge_rate=0.05 <= threshold=0.17"
            ),
            "backup" => {
                format!("{ts} verify ok: amem-x restored and served (live_items=10, manifest=10)")
            }
            "consolidate_health" => {
                format!("{ts} ok: validated=5 llm_calls=0 false_pos=0 lint=0 plans_held=0")
            }
            "code_refresh" => "repo=amem path=/p rc=0 elapsed_ms=65".into(),
            _ => String::new(),
        }
    }

    #[test]
    fn missing_state_dir_is_not_available_and_not_red() {
        let tmp = tempfile::tempdir().unwrap();
        let r = maintenance_report_at(&tmp.path().join("nope"), Utc::now());
        assert!(!r.available);
        assert!(r.ok);
        assert!(r.issues.is_empty());
    }

    #[test]
    fn all_good_recent_logs_are_ok() {
        let tmp = tempfile::tempdir().unwrap();
        let now = Utc::now();
        let ts = now.to_rfc3339();
        for (name, file) in CHECK_FILES {
            std::fs::write(tmp.path().join(file), good_line(name, &ts) + "\n").unwrap();
        }
        let r = maintenance_report_at(tmp.path(), now);
        assert!(r.available && r.ok, "{:?}", r.issues);
        assert_eq!(r.checks.len(), CHECK_FILES.len());
        assert!(r.checks.iter().all(|c| c.ok && !c.stale));
    }

    #[test]
    fn a_red_last_run_names_the_job() {
        let tmp = tempfile::tempdir().unwrap();
        let now = Utc::now();
        let ts = now.to_rfc3339();
        for (name, file) in CHECK_FILES {
            std::fs::write(tmp.path().join(file), good_line(name, &ts) + "\n").unwrap();
        }
        std::fs::write(
            tmp.path().join("consolidation-summary.log"),
            format!("{ts} ERROR: consolidate HTTP 000 (timeout)\n"),
        )
        .unwrap();
        let r = maintenance_report_at(tmp.path(), now);
        assert!(!r.ok);
        assert!(
            r.issues.iter().any(|i| i.starts_with("consolidate:")),
            "{:?}",
            r.issues
        );
    }

    #[test]
    fn backup_ok_holds_when_prune_lines_follow_the_status() {
        let tmp = tempfile::tempdir().unwrap();
        let now = Utc::now();
        let ts = now.to_rfc3339();
        for (name, file) in CHECK_FILES {
            std::fs::write(tmp.path().join(file), good_line(name, &ts) + "\n").unwrap();
        }
        std::fs::write(
            tmp.path().join("backup.log"),
            format!("{ts} backup ok: gen\n{ts} verify ok: gen restored\n{ts} pruned old-gen\n"),
        )
        .unwrap();
        let r = maintenance_report_at(tmp.path(), now);
        assert!(r.ok, "{:?}", r.issues);
    }

    #[test]
    fn an_old_good_line_is_stale_and_names_the_job() {
        let tmp = tempfile::tempdir().unwrap();
        let now = Utc::now();
        let old = (now - Duration::hours(48)).to_rfc3339();
        for (name, file) in CHECK_FILES {
            let path = tmp.path().join(file);
            std::fs::write(&path, good_line(name, &old) + "\n").unwrap();
            // code-refresh lines carry no timestamp: its age comes from the file mtime.
            let when = std::time::SystemTime::from(now - Duration::hours(48));
            let f = std::fs::File::options().write(true).open(&path).unwrap();
            f.set_times(std::fs::FileTimes::new().set_modified(when))
                .unwrap();
        }
        let r = maintenance_report_at(tmp.path(), now);
        assert!(!r.ok);
        assert!(
            r.issues.iter().all(|i| i.contains("stale")),
            "{:?}",
            r.issues
        );
        assert!(r.checks.iter().all(|c| c.stale && c.ok));
    }

    #[test]
    fn a_missing_job_log_is_an_issue() {
        let tmp = tempfile::tempdir().unwrap();
        let now = Utc::now();
        let ts = now.to_rfc3339();
        for (name, file) in CHECK_FILES {
            if *file == "no-loss-gate-summary.log" {
                continue;
            }
            std::fs::write(tmp.path().join(file), good_line(name, &ts) + "\n").unwrap();
        }
        let r = maintenance_report_at(tmp.path(), now);
        assert!(!r.ok);
        assert!(
            r.issues
                .iter()
                .any(|i| i.starts_with("no_loss_gate: missing"))
        );
    }

    #[test]
    fn code_refresh_nonzero_rc_in_the_tail_is_red() {
        let tmp = tempfile::tempdir().unwrap();
        let now = Utc::now();
        let ts = now.to_rfc3339();
        for (name, file) in CHECK_FILES {
            std::fs::write(tmp.path().join(file), good_line(name, &ts) + "\n").unwrap();
        }
        std::fs::write(
            tmp.path().join("code-refresh.log"),
            "repo=amem path=/p rc=1 elapsed_ms=65\n",
        )
        .unwrap();
        let r = maintenance_report_at(tmp.path(), now);
        assert!(!r.ok);
        assert!(r.issues.iter().any(|i| i.starts_with("code_refresh:")));
    }
}
