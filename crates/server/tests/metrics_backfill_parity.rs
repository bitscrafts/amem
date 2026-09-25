//! Differential test: `amem metrics --backfill` vs the retired Python script.
//!
//! WHY THIS TEST EXISTS
//!
//! `backfill-metrics.py` rebuilt the metrics series from rotated logs. The port is
//! only safe if it reproduces the Python's output exactly, because a backfilled
//! row that differs in shape or in which fields are present would corrupt the
//! series it is being merged into — and a *reconstructed* row must stay
//! distinguishable from a LIVE one (`backfill: true`, `source`), which is the
//! whole honesty rule of this tool.
//!
//! THE FIXTURE IS MTIME-SENSITIVE, AND THAT IS THE POINT
//!
//! `consolidation.log` lines carry no timestamp, so both implementations derive
//! `ts` from the FILE MTIME and mark the row `ts_from: "file_mtime"`. A fixture
//! therefore depends on file metadata, not only on file contents: copy the files
//! and the mtimes change, so the expected output changes. The first attempt at
//! this fixture did exactly that and produced 11 rows; with realistic mtimes it
//! produces 15, because the four gz generations no longer collide in the dedup
//! key. **That is why the test SETS the mtimes itself instead of trusting the
//! checkout** — a fixture that passes today and fails tomorrow is worse than none.
//!
//! The fixture lives on a COPY under the test's own scratch directory, because
//! setting mtimes on a checked-in file is not something a test should do to the
//! working tree.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use agent_memory_server::metrics_append::to_python_json;
use agent_memory_server::metrics_backfill::build_backfill;

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/metrics-backfill")
}

/// The mtimes the reference output was generated against, matching the host's own
/// rotation times. Kept in one place so the test and the fixture cannot drift.
const MTIMES: &[(&str, &str)] = &[
    ("consolidation.log", "2026-09-24T05:07:00Z"),
    ("consolidation.log.1.gz", "2026-09-24T05:00:00Z"),
    ("consolidation.log.2.gz", "2026-09-23T03:00:00Z"),
    ("consolidation.log.3.gz", "2026-09-22T03:00:00Z"),
    ("consolidation.log.4.gz", "2026-09-22T00:18:00Z"),
    ("consolidation-summary.log", "2026-09-24T05:07:00Z"),
    ("consolidation-summary.log.1.gz", "2026-09-24T05:00:00Z"),
    ("consolidation-summary.log.2.gz", "2026-09-23T03:00:00Z"),
    ("consolidation-summary.log.3.gz", "2026-09-22T03:00:00Z"),
    ("consolidation-summary.log.4.gz", "2026-09-22T00:18:00Z"),
    ("no-loss-gate-summary.log", "2026-09-24T05:45:00Z"),
];

/// Copy the fixture state into a scratch dir and apply the pinned mtimes.
///
/// A raw copy is not enough: the test must own the directory it timestamps.
fn staged_state(tag: &str) -> PathBuf {
    let src = fixture_dir().join("state");
    let dst = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/metrics-backfill")
        .join(format!("_scratch-{tag}"));
    let _ = std::fs::remove_dir_all(&dst);
    std::fs::create_dir_all(&dst).expect("create scratch");
    for entry in std::fs::read_dir(&src).expect("read fixture state") {
        let entry = entry.expect("dir entry");
        let name = entry.file_name();
        std::fs::copy(entry.path(), dst.join(&name)).expect("copy fixture file");
    }
    apply_mtimes(&dst);
    dst
}

/// Set each file's mtime to the pinned value, via `touch -d` (UTC).
///
/// `touch` rather than a Rust crate: it is exactly how the reference was
/// generated, so the two sides agree by construction rather than by a
/// reimplementation of timestamp setting.
fn apply_mtimes(dir: &Path) {
    for (name, when) in MTIMES {
        let path = dir.join(name);
        if !path.exists() {
            continue;
        }
        let status = std::process::Command::new("touch")
            .arg("-d")
            .arg(when)
            .arg(&path)
            .status()
            .expect("run touch");
        assert!(status.success(), "touch -d {when} {}", path.display());
    }
}

/// The reference output the PYTHON script produced on the identical inputs.
fn reference_lines() -> Vec<String> {
    let path = fixture_dir().join("ref-backfill.jsonl");
    let text =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_string)
        .collect()
}

/// THE DECISIVE TEST: every row, rendered, byte-identical to the Python's output.
#[test]
fn the_rendered_output_is_byte_identical_to_the_python_script() {
    let state = staged_state("bytes");
    let rows: Vec<BTreeMap<String, serde_json::Value>> = build_backfill(&state);
    let got: Vec<String> = rows.iter().map(to_python_json).collect();
    let want = reference_lines();

    assert_eq!(
        want.len(),
        got.len(),
        "ROW COUNT differs: python wrote {}, port wrote {}",
        want.len(),
        got.len()
    );
    for (i, (w, g)) in want.iter().zip(got.iter()).enumerate() {
        assert_eq!(
            w, g,
            "row {i} differs from the Python script's output\n  py  : {w}\n  port: {g}"
        );
    }
    let _ = std::fs::remove_dir_all(&state);
}

/// The HONESTY RULE: every backfilled row must be marked, and must name its
/// source. A reconstructed row that cannot be told from a live one defeats the
/// purpose of marking them at all.
#[test]
fn every_row_is_marked_backfill_and_names_its_source() {
    let state = staged_state("marks");
    let rows = build_backfill(&state);
    assert!(!rows.is_empty(), "fixture must produce rows");
    for (i, r) in rows.iter().enumerate() {
        assert_eq!(
            r.get("backfill"),
            Some(&serde_json::Value::from(true)),
            "row {i} must carry `backfill: true`"
        );
        let src = r
            .get("source")
            .and_then(|v| v.as_str())
            .unwrap_or_else(|| panic!("row {i} must name its source"));
        assert!(!src.is_empty(), "row {i} has an empty source");
    }
    let _ = std::fs::remove_dir_all(&state);
}

/// Rows whose `ts` could not be observed must SAY SO. `consolidation.log` has no
/// timestamp in the line, so its rows carry `ts_from: "file_mtime"` — a
/// reconstruction, explicitly labelled.
#[test]
fn an_mtime_derived_timestamp_is_labelled_as_such() {
    let state = staged_state("tsfrom");
    let rows = build_backfill(&state);
    let from_full = rows.iter().filter(|r| {
        r.get("source")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .starts_with("consolidation.log")
    });
    let mut seen_any = false;
    for r in from_full {
        seen_any = true;
        assert_eq!(
            r.get("ts_from").and_then(|v| v.as_str()),
            Some("file_mtime"),
            "a full-JSON row's ts comes from the file mtime and must say so"
        );
    }
    assert!(seen_any, "the fixture must contain full-JSON rows");
    let _ = std::fs::remove_dir_all(&state);
}

/// ABSENT IS NOT ZERO — the backfill variant: a line that does not carry a field
/// must not gain that field at all. (Contrast `--append`, where an unreadable
/// counter occupies a key and must be `null`. Both are correct for their input:
/// this tool walks history, so an absent counter is simply not a key.)
#[test]
fn an_absent_field_is_omitted_not_zeroed() {
    let state = staged_state("absent");
    let rows = build_backfill(&state);
    // No row in this fixture carries `gate_threshold` as a missing-then-zeroed
    // value: assert that any row with `gate_rate` either has the sibling fields
    // or does not have them AT ALL — never 0 as a stand-in.
    let mut checked = 0;
    for r in &rows {
        for key in ["gate_total", "gate_unreachable", "sum_lint_issues"] {
            if let Some(v) = r.get(key) {
                assert_ne!(
                    v,
                    &serde_json::Value::from(0),
                    "`{key}` must not be invented as 0 when the source omitted it \
                     (row source: {:?})",
                    r.get("source")
                );
                checked += 1;
            }
        }
    }
    assert!(checked > 0, "the fixture must exercise present counters");
    let _ = std::fs::remove_dir_all(&state);
}

/// The dedup rule: a night present in BOTH the full-JSON log and the compact
/// summary must appear ONCE, keeping the summary's counters.
#[test]
fn a_night_in_both_logs_appears_once() {
    let state = staged_state("dedupe");
    let rows = build_backfill(&state);
    let mut keys: Vec<String> = rows
        .iter()
        .map(|r| {
            r.get("ts")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .chars()
                .take(16)
                .collect()
        })
        .collect();
    let before = keys.len();
    keys.sort();
    keys.dedup();
    assert_eq!(
        before,
        keys.len(),
        "the same minute must not appear twice after dedup"
    );
    let _ = std::fs::remove_dir_all(&state);
}
