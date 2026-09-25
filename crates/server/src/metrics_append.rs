//! `amem metrics --append` — write ONE row to the append-only metrics series.
//!
//! WHY THIS LIVES IN THE BINARY
//!
//! This replaces `deploy/amem-metrics-append.sh` (140 lines of shell wrapping an
//! embedded Python heredoc), which ran from a systemd timer every night at 08:05
//! UTC. It is the ONLY producer of the metrics series, so it is the highest-value
//! script to move: as a subcommand it ships inside the binary that is already
//! deployed, cannot drift from the repo, and needs no Python at run time on the
//! host. (The host has no repo checkout — `cargo xtask` is not an option for
//! anything a timer runs. See register C85.)
//!
//! THE DESIGN RULES, PRESERVED EXACTLY — each one exists because of a recorded
//! failure, so none of them is a style preference:
//!
//! 1. **ABSENT IS NOT ZERO.** A counter that could not be read is written as
//!    JSON `null`, never `0`. Otherwise a broken reader looks like a quiet night
//!    — the `validated=0` failure mode already recorded as C37. This is why the
//!    row is a `BTreeMap<String, Value>` and not a struct of `i64`s: a struct
//!    cannot distinguish "read 0" from "could not read".
//! 2. **IT NEVER FAILS THE CALLER.** A metrics append that breaks the nightly job
//!    is worse than no metrics, so errors go to stderr and the exit code is
//!    ALWAYS 0. `run_append` therefore returns `ExitCode::SUCCESS` on every path,
//!    including a write failure.
//! 3. **EVERY ROW IS SELF-DESCRIBING.** `ts` (UTC ISO-8601) and `sources`
//!    (which files were actually READ — a file that existed but was empty still
//!    counts as read, which is why the list is built in the reader and not from
//!    a static list of filenames).
//!
//! BYTE-EXACT OUTPUT, ON PURPOSE
//!
//! The existing series on the host was written by Python's
//! `json.dumps(row, sort_keys=True)`. That format is NOT serde_json's compact
//! form: Python emits `{"a": 1, "b": 2}` (a space after `:` and after `,`) and
//! escapes non-ASCII as `\uXXXX` (`ensure_ascii=True`), while serde_json emits
//! `{"a":1,"b":2}` and leaves UTF-8 alone. Writing serde's form would leave the
//! file with two different row shapes side by side, so `to_python_json` below
//! reproduces Python's exact output and the parity test asserts BYTE EQUALITY
//! against a row the old script produced on the same inputs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde_json::Value;

/// Filenames this reads. The ORDER is the reference's read order, and it is
/// observable: `sources` lists them in it.
const GATE_LOG: &str = "no-loss-gate-summary.log";
const CONSOLIDATION_LOG: &str = "consolidation.log";
const CONSOLIDATION_SUMMARY: &str = "consolidation-summary.log";
const HEALTH_BASELINE: &str = "consolidate-health-baseline.env";

/// Where the series lives by default, matching the script's `AMEM_STATE_DIR` /
/// `AMEM_METRICS_LOG` defaults.
pub fn default_state_dir() -> PathBuf {
    // Let-chains (edition 2024) keep this to one condition: the variable must be
    // present AND non-empty, because an empty value is a misconfiguration and
    // silently treating it as "unset" would hide it.
    if let Ok(v) = std::env::var("AMEM_STATE_DIR")
        && !v.is_empty()
    {
        return PathBuf::from(v);
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/root".to_string());
    PathBuf::from(home).join(".local/state/amem")
}

pub fn default_append_log() -> PathBuf {
    if let Ok(v) = std::env::var("AMEM_METRICS_LOG")
        && !v.is_empty()
    {
        return PathBuf::from(v);
    }
    default_state_dir().join("metrics.jsonl")
}

/// Read a file from the state dir, recording the name in `sources` when the read
/// SUCCEEDS — including when the file is empty.
///
/// The `if txt:` tests in the original are falsy on an EMPTY string, so an empty
/// but present file registers as a source and contributes no metrics. That is a
/// real distinction: it says "I looked and there was nothing", which is not the
/// same as "I could not look".
fn read_state(state_dir: &Path, name: &str, sources: &mut Vec<String>) -> Option<String> {
    let p = state_dir.join(name);
    match std::fs::read_to_string(&p) {
        Ok(text) => {
            sources.push(name.to_string());
            Some(text)
        }
        Err(_) => None,
    }
}

/// `int(s)`, with absent staying absent.
///
/// Mirrors Python's `int()` for the shapes these files contain (optional sign,
/// surrounding whitespace). A value that is not an integer — `91.5`, a date, a
/// word — yields `None`, which becomes JSON `null`, NOT zero. See rule 1.
fn num(s: Option<&str>) -> Value {
    match s {
        None => Value::Null,
        Some(v) => match v.trim().parse::<i64>() {
            Ok(n) => Value::from(n),
            Err(_) => Value::Null,
        },
    }
}

/// Capture group 1 of `pattern` in `text`, or `None`.
///
/// A tiny hand-rolled helper rather than a `regex` dependency: every pattern this
/// needs is "literal prefix, then a run of digits or `[0-9.]`", and the reference
/// used `re.search` only for that. Keeping it dependency-free also keeps `xtask`'s
/// "must build offline" property for the server crate.
fn capture_after<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let at = text.find(prefix)? + prefix.len();
    let rest = &text[at..];
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(rest.len());
    if end == 0 { None } else { Some(&rest[..end]) }
}

/// Last non-blank line, or `None`. Mirrors `[l for l in text.splitlines() if l.strip()]`[-1].
fn last_nonblank(text: &str) -> Option<&str> {
    text.lines().rev().find(|l| !l.trim().is_empty())
}

/// Parse a numeric capture into a JSON number, or `null` when the pattern is
/// absent. `want_float` selects between `f64` and `i64`, matching the reference's
/// split between `rate`/`threshold` and the integer counters.
fn field(text: &str, prefix: &str, want_float: bool) -> Value {
    match capture_after(text, prefix) {
        None => Value::Null,
        Some(raw) => {
            if want_float {
                match raw.parse::<f64>() {
                    Ok(f) => Value::from(f),
                    Err(_) => Value::Null,
                }
            } else {
                match raw.parse::<i64>() {
                    Ok(n) => Value::from(n),
                    Err(_) => Value::Null,
                }
            }
        }
    }
}

/// Build the metrics row from the state dir. Split out from `run_append` so the
/// tests can assert the row without touching the filesystem's append path.
pub fn build_row(state_dir: &Path) -> BTreeMap<String, Value> {
    let mut row: BTreeMap<String, Value> = BTreeMap::new();
    let mut sources: Vec<String> = Vec::new();

    row.insert(
        "ts".to_string(),
        Value::from(Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()),
    );

    // --- no-loss gate: the last summary line ---------------------------------
    // The nested `if let` pairs below are collapsed into let-chains (edition
    // 2024): read a file, then take its last non-blank line, and only then parse.
    if let Some(txt) = read_state(state_dir, GATE_LOG, &mut sources)
        && let Some(line) = last_nonblank(&txt)
    {
        // First whitespace-delimited field is the timestamp.
        let ts = line.split_whitespace().next().unwrap_or("");
        row.insert("gate_ts".to_string(), Value::from(ts));
        // The word REGRESSION anywhere in the line means the gate failed.
        row.insert(
            "gate_ok".to_string(),
            Value::from(!line.contains("REGRESSION")),
        );
        row.insert("gate_rate".to_string(), field(line, "rate=", true));
        row.insert(
            "gate_threshold".to_string(),
            field(line, "threshold=", true),
        );
        row.insert("gate_total".to_string(), field(line, "total=", false));
        row.insert(
            "gate_unreachable".to_string(),
            field(line, "unreachable=", false),
        );
    }

    // --- consolidation: the last summary JSON --------------------------------
    // The JSON is copied KEY BY KEY, not wholesale: the series is a curated
    // projection, and copying unknown fields would let a future addition to
    // `consolidation.log` silently change the schema of the series.
    if let Some(txt) = read_state(state_dir, CONSOLIDATION_LOG, &mut sources)
        && let Some(line) = last_nonblank(&txt)
    {
        match serde_json::from_str::<Value>(line) {
            Ok(d) => {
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
                        row.insert(format!("cons_{k}"), v.clone());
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
                            row.insert(format!("synth_{k}"), v.clone());
                        }
                    }
                }
            }
            // A malformed line is RECORDED, not ignored: the caller must be
            // able to tell "consolidation wrote nothing" from "I could not
            // read what it wrote".
            Err(_) => {
                row.insert("cons_parse_error".to_string(), Value::from(true));
            }
        }
    }

    // --- consolidation-summary.log: the compact per-night `k=v` line ---------
    // A SEPARATE, smaller file the cron writes alongside the full JSON above. It
    // is the one a human reads, and reading both means the series does not depend
    // on which file survives rotation.
    if let Some(txt) = read_state(state_dir, CONSOLIDATION_SUMMARY, &mut sources)
        && let Some(line) = last_nonblank(&txt)
    {
        let ts = line.split_whitespace().next().unwrap_or("");
        row.insert("summary_ts".to_string(), Value::from(ts));
        for (key, prefix) in [
            ("sum_archived", "archived="),
            ("sum_hard_deleted", "hard_deleted="),
            ("sum_merged", "merged="),
            ("sum_sem_merged", "sem_merged="),
            ("sum_rescored", "rescored="),
            ("sum_typed", "typed="),
            ("sum_validated", "validated="),
            ("sum_false_pos", "false_pos="),
            ("sum_lint_issues", "lint_issues="),
        ] {
            row.insert(key.to_string(), field(line, prefix, false));
        }
    }

    // --- health watcher: the baseline env -----------------------------------
    // `B_<NAME>=<n>` becomes `health_<name>`. The prefix strip is a PREFIX strip
    // only (`removeprefix`), so a key that does not start with `B_` keeps its
    // whole name.
    if let Some(txt) = read_state(state_dir, HEALTH_BASELINE, &mut sources) {
        for line in txt.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let stripped = k.trim().strip_prefix("B_").unwrap_or(k.trim());
                row.insert(format!("health_{stripped}"), num(Some(v)));
            }
        }
    }

    row.insert(
        "sources".to_string(),
        Value::Array(sources.into_iter().map(Value::from).collect()),
    );
    row
}

/// Escape a string the way Python's `json.dumps(ensure_ascii=True)` does.
///
/// The only difference from serde_json's escaping is the non-ASCII handling:
/// Python emits `\uXXXX` for everything at or above U+007F, serde_json passes it
/// through as UTF-8. Reproducing Python here is what keeps new rows byte-identical
/// to the fifteen already in the series.
fn escape_python(value: &str, out: &mut String) {
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) >= 0x7f => {
                // Python uses lowercase hex, four digits, no padding beyond 4.
                let cp = c as u32;
                if cp > 0xffff {
                    // Astral plane: UTF-16 surrogate pair, which is what Python's
                    // ensure_ascii emits.
                    let v = cp - 0x10000;
                    let hi = 0xd800 + (v >> 10);
                    let lo = 0xdc00 + (v & 0x3ff);
                    out.push_str(&format!("\\u{hi:04x}\\u{lo:04x}"));
                } else {
                    out.push_str(&format!("\\u{cp:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Serialize a scalar value the way Python's `json.dumps` does.
fn write_scalar(v: &Value, out: &mut String) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::String(s) => escape_python(s, out),
        // Integers and floats: serde_json's rendering of a scalar is already the
        // shortest round-trip form, which is what Python's `repr` produces for
        // the values in this series (all small counts and 0..1 rates). The parity
        // test is what holds this claim honest — it compares bytes, not shapes.
        other => out.push_str(&other.to_string()),
    }
}

/// Reproduce Python's `json.dumps(row, sort_keys=True)` byte for byte.
///
/// Default separators in Python are `", "` between items and `": "` between key
/// and value — note the SPACE after the colon, which serde_json's compact form
/// does not emit. `BTreeMap` provides the sorted key order.
pub fn to_python_json(row: &BTreeMap<String, Value>) -> String {
    let mut out = String::from("{");
    for (i, (k, v)) in row.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        escape_python(k, &mut out);
        out.push_str(": ");
        match v {
            Value::Array(items) => {
                out.push('[');
                for (j, item) in items.iter().enumerate() {
                    if j > 0 {
                        out.push_str(", ");
                    }
                    write_scalar(item, &mut out);
                }
                out.push(']');
            }
            other => write_scalar(other, &mut out),
        }
    }
    out.push('}');
    out
}

/// `amem metrics --append` — append one row and stay out of the way.
///
/// ALWAYS returns 0. See design rule 2: a metrics failure must never be the
/// reason a nightly job reports failure. The `i32` return matches
/// [`crate::metrics::run_report`] so `main` can pass either straight to
/// `process::exit`.
pub fn run_append(state_dir: &Path, log: &Path) -> i32 {
    let row = build_row(state_dir);
    let line = to_python_json(&row);

    if let Some(parent) = log.parent() {
        // A failure to create the directory is reported but not fatal, exactly
        // like the script's `mkdir -p ... || true`.
        if let Err(e) = std::fs::create_dir_all(parent) {
            eprintln!("metrics: could not create {}: {e}", parent.display());
        }
    }

    use std::io::Write;
    let appended = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .and_then(|mut f| writeln!(f, "{line}"));
    match appended {
        Ok(()) => {
            println!("metrics: appended to {}", log.display());
            0
        }
        Err(e) => {
            eprintln!("metrics: FAILED to append to {}: {e}", log.display());
            0
        }
    }
}
