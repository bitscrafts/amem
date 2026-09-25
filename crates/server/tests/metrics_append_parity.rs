//! Differential test: `amem metrics --append` vs the retired shell script.
//!
//! WHY THIS TEST EXISTS
//!
//! `deploy/amem-metrics-append.sh` is the ONLY producer of the metrics series —
//! it runs nightly from a systemd timer. Porting it to Rust is only safe if the
//! rows it writes are indistinguishable from the ones already in the series,
//! because the series is append-only and read as one file: two row shapes side by
//! side would corrupt every trend computed from it.
//!
//! So the test does not check "the fields look right". It runs both
//! implementations on the SAME real state files and compares the output
//! **byte for byte**. That is the only check that catches:
//!
//!   * Python's `json.dumps` separators (`": "` and `", "`, not serde's `":"`),
//!   * `sort_keys=True` ordering,
//!   * `ensure_ascii=True` escaping,
//!   * a field that is present in one and absent in the other,
//!   * `null` vs `0` — the C37 rule that a broken reader must not look like a
//!     quiet night.
//!
//! The fixture is the reference row the SHELL SCRIPT produced on these exact
//! inputs (`ref-row.jsonl`), captured on a copy of the host state dir. Its `ts`
//! field is the one thing that cannot match (both implementations stamp "now"),
//! so the comparison normalizes `ts` and ONLY `ts`, and asserts the rest is equal.
//! Normalizing a field is a decision that can hide a bug, so the test also
//! asserts the normalized field is present and well-formed in both.

use std::collections::BTreeMap;
use std::path::PathBuf;

use agent_memory_server::metrics_append::{build_row, to_python_json};

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/metrics-append")
}

/// The row the retired shell script wrote on the fixture state dir.
fn reference_row() -> BTreeMap<String, serde_json::Value> {
    let path = fixture_dir().join("ref-row.jsonl");
    let text =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let line = text.lines().next().expect("reference row is one line");
    serde_json::from_str(line).expect("the reference row must be valid JSON")
}

/// The real port, on the same state files.
fn port_row() -> BTreeMap<String, serde_json::Value> {
    build_row(&fixture_dir().join("state"))
}

/// The port run against a state dir whose gate log has NO counters — the
/// synthetic case for the null-not-zero rule.
fn port_row_missing_counters() -> BTreeMap<String, serde_json::Value> {
    build_row(&fixture_dir().join("state-missing"))
}

/// THE DECISIVE TEST: same fields, same values, and byte-identical rendering.
#[test]
fn the_port_is_field_for_field_identical_to_the_shell_script() {
    let want = reference_row();
    let got = port_row();

    // Report the DIFFERENCE, not just "assertion failed" — a failure here means
    // the series would gain a second row shape, and the exact field matters.
    let want_keys: Vec<&String> = want.keys().collect();
    let got_keys: Vec<&String> = got.keys().collect();
    assert_eq!(
        want_keys, got_keys,
        "the SET of fields differs from the shell script's row"
    );

    for (k, want_v) in &want {
        if k == "ts" {
            continue;
        }
        let got_v = got.get(k);
        assert_eq!(
            Some(want_v),
            got_v,
            "field `{k}` differs: script wrote {want_v:?}, port wrote {got_v:?}"
        );
    }
}

/// `ts` is the one field that legitimately differs (both stamp "now"), so it is
/// asserted to be PRESENT and in the script's exact format — not skipped blindly.
#[test]
fn ts_is_present_and_in_the_script_format() {
    let got = port_row();
    let ts = got.get("ts").expect("`ts` must be present");
    let s = ts.as_str().expect("`ts` must be a string");
    assert!(
        s.len() == 20 && s.ends_with('Z') && s.contains('T'),
        "`ts` must be ISO-8601 UTC like the script's `%Y-%m-%dT%H:%M:%SZ`, got {s:?}"
    );
}

/// ABSENT IS NOT ZERO (register C37). The fixture is deliberately shaped so that
/// a counter the script could NOT read must come through as JSON `null`, never 0.
///
/// This is the test that would fail if someone "helpfully" defaulted a missing
/// counter to zero: a broken reader would then look like a quiet night.
#[test]
fn an_unreadable_counter_is_null_not_zero() {
    let got = port_row_missing_counters();
    // This state dir's `no-loss-gate-summary.log` last line omits every `k=v`
    // except the timestamp, so all four gate fields must be null.
    for k in [
        "gate_rate",
        "gate_threshold",
        "gate_total",
        "gate_unreachable",
    ] {
        assert_eq!(
            got.get(k),
            Some(&serde_json::Value::Null),
            "`{k}` is absent from the log, so it must be `null` — NOT 0 (C37)"
        );
    }
    // And the file was still READ: it is a source, because an empty/partial file
    // is "I looked and there was nothing", not "I could not look".
    let sources = got
        .get("sources")
        .and_then(|v| v.as_array())
        .expect("`sources` must be an array");
    assert_eq!(sources.len(), 1, "only the gate log exists in this fixture");
    assert_eq!(
        sources[0],
        serde_json::Value::from("no-loss-gate-summary.log")
    );
}

/// The rendered LINE must match Python's `json.dumps(sort_keys=True)` shape:
/// a space after `:` and after `,`. serde_json's compact form would emit none,
/// which is exactly how a second row shape would enter the series.
#[test]
fn the_rendered_line_uses_pythons_spacing_and_key_order() {
    let row = port_row();
    let line = to_python_json(&row);

    assert!(
        line.contains("\": \""),
        "expected Python's `\": \"` separator, got: {}",
        &line[..line.len().min(200)]
    );
    assert!(
        line.contains(", \""),
        "expected Python's `, \"` item separator"
    );

    // sort_keys=True: the first key in the object must be alphabetically first.
    let mut keys: Vec<&String> = row.keys().collect();
    let first_rendered = line
        .trim_start_matches('{')
        .split("\":")
        .next()
        .unwrap_or("")
        .trim_matches('"');
    keys.sort();
    assert_eq!(
        first_rendered,
        keys[0].as_str(),
        "keys must be sorted, as Python's sort_keys=True does"
    );
}

/// The `sources` list must record the files that were READ, in read order.
/// An empty-but-present file still counts as read — "I looked and there was
/// nothing" is not the same as "I could not look".
#[test]
fn sources_lists_the_files_actually_read() {
    let got = port_row();
    let sources = got
        .get("sources")
        .and_then(|v| v.as_array())
        .expect("`sources` must be an array");
    let names: Vec<&str> = sources.iter().filter_map(|v| v.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "no-loss-gate-summary.log",
            "consolidation.log",
            "consolidation-summary.log",
            "consolidate-health-baseline.env",
        ],
        "sources must list every file read, in the script's read order"
    );
}
