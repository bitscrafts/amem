//! `amem metrics --backfill` — rebuild the series from history still on disk.
//!
//! WHY THIS EXISTS
//!
//! `--append` starts the series going FORWARD. But usable history already exists
//! — the gate's own summary log, and the rotated consolidation logs (KEEP=4
//! generations) — and rotation discards it. A series that only starts today
//! cannot answer "how has this behaved over the last few days" until several days
//! have passed, which is the exact question this instrumentation exists to
//! answer. So recover what is recoverable, and mark each row with where it came
//! from.
//!
//! This replaces `deploy/backfill-metrics.py` (168 lines).
//!
//! THE HONESTY RULE, PRESERVED EXACTLY
//!
//! A reconstructed row carries `backfill: true` and `source` naming the file it
//! came from. A backfilled row must NEVER be indistinguishable from a live one —
//! live rows are written by `--append` as they happen, and **their absence of
//! `backfill` is meaningful**. Collapsing that distinction would silently mix
//! reconstruction with observation in one series.
//!
//! ABSENT IS NOT ZERO, again: a missing field is OMITTED, never written as 0.
//! Note the difference in mechanism from `--append`, and that both are correct
//! for their input: `--append` reads a latest-row summary, so an unreadable
//! counter still occupies a key and must be `null`; `--backfill` walks history,
//! so an absent counter is simply not a key on that row.
//!
//! THE `ts` OF A ROTATED ROW COMES FROM THE FILE MTIME, AND THAT IS FRAGILE
//!
//! `consolidation.log` lines carry no timestamp of their own, so the script used
//! the file's mtime and recorded `ts_from: "file_mtime"` to say so. That is
//! preserved — but it means this tool's output depends on file metadata, not only
//! on file CONTENTS. A test fixture for it must therefore control mtimes
//! explicitly: copying the files resets them, and a fixture that passes today and
//! fails tomorrow is worse than no fixture. `metrics_backfill_parity.rs` sets
//! these mtimes before comparing.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use chrono::{TimeZone, Utc};
use serde_json::Value;

use crate::metrics_append::to_python_json;

/// Read a possibly-gzipped state file, or `None` when it is absent or unreadable.
///
/// A `None` here means "this generation does not exist", which is normal —
/// rotation keeps a bounded number of them. It is never an error condition.
fn read_maybe_gz(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    if path.extension().and_then(|e| e.to_str()) == Some("gz") {
        let mut out = String::new();
        // A corrupt gz is skipped like a missing file, matching the script's
        // `except OSError: continue`. The alternative — aborting the whole
        // backfill — would lose every other generation to one bad file.
        flate2::read::GzDecoder::new(&bytes[..])
            .read_to_string(&mut out)
            .ok()?;
        Some(out)
    } else {
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// `int(s)` / `float(s)` where the script applied them, staying absent when the
/// pattern does not match. A non-matching field is OMITTED, not zeroed.
fn num_field(line: &str, prefix: &str) -> Option<Value> {
    let at = line.find(prefix)? + prefix.len();
    let rest = &line[at..];
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    rest[..end].parse::<f64>().ok().map(Value::from)
}

fn int_field(line: &str, prefix: &str) -> Option<Value> {
    let at = line.find(prefix)? + prefix.len();
    let rest = &line[at..];
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    rest[..end].parse::<i64>().ok().map(Value::from)
}

/// `no-loss-gate-summary.log`: one line per gate run, oldest first.
fn gate_rows(state: &Path) -> Vec<BTreeMap<String, Value>> {
    let mut rows = Vec::new();
    let Some(txt) = read_maybe_gz(&state.join("no-loss-gate-summary.log")) else {
        return rows;
    };
    for ln in txt.lines().filter(|l| !l.trim().is_empty()) {
        let mut r: BTreeMap<String, Value> = BTreeMap::new();
        r.insert(
            "ts".to_string(),
            Value::from(ln.split_whitespace().next().unwrap_or("")),
        );
        r.insert("backfill".to_string(), Value::from(true));
        r.insert(
            "source".to_string(),
            Value::from("no-loss-gate-summary.log"),
        );
        // The word REGRESSION anywhere in the line means the gate failed.
        r.insert(
            "gate_ok".to_string(),
            Value::from(!ln.contains("REGRESSION")),
        );
        // `gate_rate`/`gate_threshold` were floats; the two counters are ints.
        for (key, prefix, is_float) in [
            ("gate_rate", "rate=", true),
            ("gate_threshold", "threshold=", true),
            ("gate_total", "total=", false),
            ("gate_unreachable", "unreachable=", false),
        ] {
            let v = if is_float {
                num_field(ln, prefix)
            } else {
                int_field(ln, prefix)
            };
            if let Some(v) = v {
                r.insert(key.to_string(), v);
            }
        }
        rows.push(r);
    }
    rows
}

/// `consolidation-summary.log[.N.gz]`: the compact per-night `k=v` line.
fn summary_rows(state: &Path) -> Vec<BTreeMap<String, Value>> {
    let mut rows = Vec::new();
    let mut names = vec!["consolidation-summary.log".to_string()];
    for i in 1..10 {
        names.push(format!("consolidation-summary.log.{i}.gz"));
    }
    for name in names {
        let Some(txt) = read_maybe_gz(&state.join(&name)) else {
            continue;
        };
        for ln in txt.lines().filter(|l| !l.trim().is_empty()) {
            let mut r: BTreeMap<String, Value> = BTreeMap::new();
            r.insert("backfill".to_string(), Value::from(true));
            r.insert("source".to_string(), Value::from(name.clone()));
            // A timestamp only when the line's first field LOOKS like one: starts
            // with a digit and contains `T`. This rejects the header/`k=v`-only
            // lines the log can contain.
            let first = ln.split_whitespace().next().unwrap_or("");
            if first.chars().next().is_some_and(|c| c.is_ascii_digit()) && first.contains('T') {
                r.insert("ts".to_string(), Value::from(first));
            }
            for (key, prefix) in [
                ("sum_archived", "archived="),
                ("sum_hard_deleted", "hard_deleted="),
                ("sum_merged", "merged="),
                ("sum_sem_merged", "sem_merged="),
                ("sum_validated", "validated="),
                ("sum_false_pos", "false_pos="),
                ("sum_lint_issues", "lint_issues="),
            ] {
                if let Some(v) = int_field(ln, prefix) {
                    r.insert(key.to_string(), v);
                }
            }
            // A line that yielded only `backfill` + `source` carries no data at
            // all, so it is dropped rather than emitted as an empty row.
            if r.len() > 2 {
                rows.push(r);
            }
        }
    }
    rows
}

/// `consolidation.log[.N.gz]`: each file holds JSON summary lines.
fn consolidation_rows(state: &Path) -> Vec<BTreeMap<String, Value>> {
    let mut rows = Vec::new();
    let mut names = vec!["consolidation.log".to_string()];
    for i in 1..10 {
        names.push(format!("consolidation.log.{i}.gz"));
    }
    for name in names {
        let path = state.join(&name);
        if !path.exists() {
            continue;
        }
        let Some(txt) = read_maybe_gz(&path) else {
            continue;
        };
        for ln in txt.lines().filter(|l| !l.trim().is_empty()) {
            let Ok(d) = serde_json::from_str::<Value>(ln) else {
                continue;
            };
            let mut r: BTreeMap<String, Value> = BTreeMap::new();
            r.insert("backfill".to_string(), Value::from(true));
            r.insert("source".to_string(), Value::from(name.clone()));
            // THE FRAGILE PART: no timestamp in the line, so the file's mtime is
            // used — and the row SAYS SO via `ts_from`, so a consumer can tell a
            // reconstructed time from an observed one.
            if let Ok(md) = std::fs::metadata(&path)
                && let Ok(mt) = md.modified()
                && let Ok(dur) = mt.duration_since(std::time::UNIX_EPOCH)
                && let Some(dt) = Utc.timestamp_opt(dur.as_secs() as i64, 0).single()
            {
                r.insert(
                    "ts".to_string(),
                    Value::from(dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()),
                );
                r.insert("ts_from".to_string(), Value::from("file_mtime"));
            }
            for k in [
                "duplicates_merged",
                "semantic_duplicates_merged",
                "memories_archived",
                "memories_hard_deleted",
                "conflicts_validated",
                "conflicts_false_positive",
                "llm_calls_made",
                "plans_held_inbox",
                "plans_not_auto_applicable",
                "synthesis_merge_guarded",
            ] {
                if let Some(v) = d.get(k) {
                    r.insert(format!("cons_{k}"), v.clone());
                }
            }
            if let Some(syn) = d.get("synthesis").and_then(|s| s.as_object()) {
                for k in [
                    "written",
                    "attempted",
                    "declined",
                    "call_failures",
                    "unparseable",
                    "write_failures",
                    "skipped_existing",
                ] {
                    if let Some(v) = syn.get(k) {
                        r.insert(format!("synth_{k}"), v.clone());
                    }
                }
            }
            rows.push(r);
        }
    }
    rows
}

/// Build the whole backfill, deduplicated and sorted. Pure — no writes — so the
/// parity test can assert the rows without touching the filesystem's output path.
pub fn build_backfill(state: &Path) -> Vec<BTreeMap<String, Value>> {
    // The concatenation ORDER is observable through the dedup step below.
    let mut rows = gate_rows(state);
    rows.extend(summary_rows(state));
    rows.extend(consolidation_rows(state));

    // DEDUPE: the same night can appear in both `consolidation.log` (full JSON)
    // and `consolidation-summary.log` (compact counters). The summary row is
    // preferred — it has the better counters — and the full-JSON row is kept only
    // when no summary exists for that minute.
    //
    // The key is the timestamp truncated to the MINUTE; a row with no timestamp
    // gets the empty key, so untimestamped rows collapse together. That is the
    // script's behaviour and it is preserved: for the full-JSON rows the mtime
    // always supplies a `ts`, so in practice only malformed summary lines land on
    // the empty key.
    let mut seen: BTreeMap<String, BTreeMap<String, Value>> = BTreeMap::new();
    for r in rows {
        let ts = r.get("ts").and_then(|v| v.as_str()).unwrap_or("");
        let key: String = ts.chars().take(16).collect();
        let src = r.get("source").and_then(|v| v.as_str()).unwrap_or("");
        if let Some(existing) = seen.get(&key) {
            // `starts_with("consolidation.log")` — and NOT the summary file, since
            // `"consolidation-summary.log"` does not begin with `"consolidation.log"`.
            if src.starts_with("consolidation.log")
                && existing.keys().any(|k| k.starts_with("sum_"))
            {
                continue;
            }
        }
        let entry = seen.entry(key).or_default();
        for (k, v) in r {
            entry.insert(k, v);
        }
    }

    let mut out: Vec<BTreeMap<String, Value>> = seen.into_values().collect();
    out.sort_by(|a, b| {
        let ka = a.get("ts").and_then(|v| v.as_str()).unwrap_or("");
        let kb = b.get("ts").and_then(|v| v.as_str()).unwrap_or("");
        ka.cmp(kb)
    });
    out
}

/// `amem metrics --backfill` — write the recovered series to `out`.
///
/// Returns 1 when there is nothing to recover. That is the script's behaviour and
/// it is deliberate: "no readable history" must be distinguishable from "wrote a
/// file", which a silent 0 would not be. (`--append` is the opposite: it always
/// exits 0, because a metrics bug must not fail a nightly job. Different callers,
/// different contracts.)
pub fn run_backfill(state: &Path, out: &Path) -> i32 {
    let rows = build_backfill(state);
    if rows.is_empty() {
        eprintln!(
            "nothing to backfill — no readable history in {}",
            state.display()
        );
        return 1;
    }

    let mut body = String::new();
    for r in &rows {
        body.push_str(&to_python_json(r));
        body.push('\n');
    }
    // A failure to create the parent is reported but does not stop the attempt,
    // matching the append path's tolerance of a missing directory.
    if let Some(parent) = out.parent()
        && !parent.as_os_str().is_empty()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        eprintln!("metrics: could not create {}: {e}", parent.display());
    }
    // F09: the default output path is the LIVE metrics file. Writing it in place truncated the
    // operator's series; an existing file is moved to `<path>.old-<ts>` first, never overwritten
    // silently.
    if out.exists() {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let backup = out.with_extension(format!(
            "{}.old-{ts}",
            out.extension().and_then(|e| e.to_str()).unwrap_or("")
        ));
        if let Err(e) = std::fs::rename(out, &backup) {
            eprintln!(
                "metrics: REFUSED to overwrite {}: cannot move it aside ({e})",
                out.display()
            );
            return 1;
        }
        eprintln!("metrics: previous file moved to {}", backup.display());
    }
    if let Err(e) = std::fs::write(out, &body) {
        eprintln!("metrics: FAILED to write {}: {e}", out.display());
        return 1;
    }

    // The same summary lines the script printed, so an operator's habits and any
    // log parser keyed on them keep working.
    let gates = rows.iter().filter(|r| r.contains_key("gate_rate")).count();
    let summs = rows
        .iter()
        .filter(|r| r.keys().any(|k| k.starts_with("sum_")))
        .count();
    let cons = rows
        .iter()
        .filter(|r| {
            r.get("source")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .starts_with("consolidation.log")
        })
        .count();
    println!("backfilled {} rows into {}", rows.len(), out.display());
    println!("  gate rows: {gates}   summary rows: {summs}   full-JSON rows: {cons}");
    if let (Some(first), Some(last)) = (rows.first(), rows.last()) {
        println!(
            "  oldest ts: {}",
            first.get("ts").and_then(|v| v.as_str()).unwrap_or("")
        );
        println!(
            "  newest ts: {}",
            last.get("ts").and_then(|v| v.as_str()).unwrap_or("")
        );
    }
    0
}

/// Default output path for a backfill, mirroring the append path's default.
pub fn default_backfill_out() -> PathBuf {
    crate::metrics_append::default_append_log()
}
