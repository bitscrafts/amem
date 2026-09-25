//! Differential test: `amem metrics --report` vs the Python script it replaced.
//!
//! WHY THIS TEST EXISTS
//!
//! `deploy/amem-metrics-report.py` was the only implementation of this report for
//! months, and the operator reads its output to decide whether the store is
//! drifting. A port that "looks right" is not evidence: the report is full of
//! formatting and rounding decisions (`%g` significant digits, the `flat/noisy`
//! rule, Python's `0.0`-is-falsy truthiness in the show/hide condition, the
//! four-sample minimum for a slope) where a plausible reimplementation differs in
//! ways nobody notices until a night when the answer matters.
//!
//! THE COMPARISON IS BYTE-FOR-BYTE
//!
//! The port reproduces C's `%g` algorithm rather than Rust's fixed-point `{:9.4}`,
//! precisely so that this test can compare the two implementations CHARACTER FOR
//! CHARACTER on the same input. A tolerant field-by-field comparison would miss
//! exactly the class of bug this is here to catch: it caught two already —
//!
//!   1. `sl.is_some()` vs Python's `or sl`: a flat series has slope `0.0`, which
//!      is FALSY in Python and was therefore hidden. Rust showed it.
//!   2. `{:9.4}` rendered integers as `1179.0000` where `%g` renders `1179`.
//!
//! Both were differences in what a human reads, and neither would have been
//! visible in a "does it look reasonable" review.
//!
//! THE INPUT IS REAL PRODUCTION DATA
//!
//! `tests/fixtures/metrics.jsonl` is a copy taken off the production host: rows
//! backfilled from rotated logs plus live rows, which is what makes it a hard
//! input (heterogeneous row shapes, an all-zero series, a rising series, a noisy
//! one). A hand-written three-row fixture would make this test much weaker, so
//! `the_fixture_is_the_real_series` asserts its provenance properties.

use std::path::{Path, PathBuf};
use std::process::Command;

use agent_memory_server::metrics;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/metrics.jsonl")
}

/// The retired script, kept beside the fixture as the reference implementation.
/// It is no longer deployed; `deploy/amem-metrics-report.py` is the same file.
fn reference_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/amem-metrics-report.py")
}

/// Run the reference implementation on the fixture.
fn python_report(extra: &[&str]) -> String {
    let out = Command::new("python3")
        .arg(reference_script())
        .arg(fixture())
        .args(extra)
        .output()
        .expect("python3 must be available to run the reference implementation");
    assert!(
        out.status.success(),
        "the reference implementation exited {}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The reference was written to a 92-dash rule and a fixed column header. If the
/// header ever drifts the byte comparison would fail for a reason that has
/// nothing to do with the port, so it is pinned here explicitly.
const HEADER: &str =
    "\n  metric                          first ->      last    delta    slope/day   verdict";

#[test]
fn the_rust_report_is_byte_identical_to_the_python_it_replaced() {
    if !fixture().exists() || !reference_script().exists() {
        panic!(
            "the differential fixture is missing: {} or {} — without it this test \
             proves nothing, and silence would be worse than failure",
            fixture().display(),
            reference_script().display()
        );
    }

    let series = metrics::load(&fixture()).expect("the fixture must parse");
    assert!(
        !series.rows.is_empty(),
        "an empty series would make this comparison vacuous"
    );

    let rust = metrics::render(&series, false, &fixture());
    let py = python_report(&[]);

    // Compare the header separately so a failure there reads clearly.
    assert!(
        py.contains(HEADER),
        "the reference output no longer has the pinned header; the comparison \
         would be meaningless. Reference was:\n{py}"
    );
    assert!(
        rust.contains(HEADER),
        "the port's header drifted from the pinned one. Port was:\n{rust}"
    );

    // THE ASSERTION: same input, same output, character for character.
    if rust != py {
        // Report the first differing line with both sides, because a 40-line diff
        // is unreadable and the first divergence is always the root cause.
        let rl: Vec<&str> = rust.lines().collect();
        let pl: Vec<&str> = py.lines().collect();
        let mut detail = String::new();
        for i in 0..rl.len().max(pl.len()) {
            let a = rl.get(i).copied().unwrap_or("<missing>");
            let b = pl.get(i).copied().unwrap_or("<missing>");
            if a != b {
                detail = format!("line {}:\n    port: {a:?}\n    py  : {b:?}", i + 1);
                break;
            }
        }
        if detail.is_empty() {
            detail = format!("lengths differ: port {} vs py {}", rl.len(), pl.len());
        }
        panic!(
            "the port is not equivalent to the implementation it replaced \
             (first divergence — {detail})\n\n--- PORT ---\n{rust}\n--- PYTHON ---\n{py}"
        );
    }

    assert!(
        !rust.is_empty(),
        "an empty report would pass a byte comparison"
    );
}

#[test]
fn full_mode_is_also_byte_identical() {
    if !fixture().exists() || !reference_script().exists() {
        panic!("the differential fixture is missing — see the other test");
    }
    let series = metrics::load(&fixture()).expect("fixture must parse");
    let rust = metrics::render(&series, true, &fixture());
    let py = python_report(&["--full"]);
    assert_eq!(
        rust, py,
        "--full must match too: it is the view used when every metric matters, \
         so a divergence there is the one most likely to mislead"
    );
    // And --full must genuinely show more than the condensed view, or the flag
    // is decorative.
    let condensed = metrics::render(&series, false, &fixture());
    assert!(
        rust.lines().count() > condensed.lines().count(),
        "--full must reveal lines the condensed report hides; if it does not, \
         either the flag is broken or this series no longer exercises it"
    );
}

/// The fixture must be the REAL series: a hand-written toy would silently weaken
/// every assertion above.
#[test]
fn the_fixture_is_the_real_series() {
    if !fixture().exists() {
        panic!("the differential fixture is missing");
    }
    let series = metrics::load(&fixture()).expect("fixture must parse");
    assert_eq!(
        series.unparseable, 0,
        "the real series has no unparseable lines; {} suggests the fixture was \
         hand-edited or corrupted",
        series.unparseable
    );
    assert!(
        series.rows.iter().any(|r| r.backfill),
        "the real series contains backfilled rows (reconstructed from rotated \
         logs); without them the heterogeneous-row path is not exercised"
    );
    assert!(
        series.rows.iter().any(|r| !r.backfill),
        "the real series contains live rows too"
    );
    // A metric that is 0 in EVERY ROW WHERE IT APPEARS must be present: it is
    // what exposed the Python truthiness difference, and it is the case a naive
    // port gets wrong.
    //
    // "Where it appears" — not "in every row". The rows are heterogeneous by
    // construction: the 14 backfilled rows carry `sum_*` counters and the live
    // row does not. My first version of this assertion required the key in every
    // row and failed for that reason; the property being guarded is about the
    // VALUES, not about coverage.
    let all_zero_where_present = |m: &str| {
        let vals: Vec<f64> = series
            .rows
            .iter()
            .filter_map(|r| r.nums.get(m).copied())
            .collect();
        vals.len() >= 2 && vals.iter().all(|v| *v == 0.0)
    };
    assert!(
        all_zero_where_present("sum_hard_deleted"),
        "the fixture must still contain a metric that is 0 wherever it appears \
         (with >=2 samples) — that is the series the `0.0 is falsy` bug lived in, \
         and without it this test no longer covers the case it was written for"
    );
}
