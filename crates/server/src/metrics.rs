//! `amem metrics --report` — read the append-only metrics series and answer
//! "how has this behaved?".
//!
//! WHY THIS IS IN THE BINARY (and not a script)
//!
//! This replaces `deploy/amem-metrics-report.py`, one of ~15 scripts the user
//! called *"inconceivable for a professional application"* (translated — this
//! repository is English-only). The scheduled jobs
//! write `metrics.jsonl`; reading it back is a job for the same artifact, so
//! there is no second thing to install, version, and drift out of sync.
//!
//! WHY THE PARSER IS HAND-WRITTEN
//!
//! `metrics.jsonl` rows are built by `deploy/amem-metrics-append.sh` from files
//! the nightly jobs write, and they are **heterogeneous by construction**:
//! a backfilled row carries `sum_*` counters, a live row carries `cons_*` and
//! `synth_*`, and any subset of them may be absent. The report must therefore
//! read an arbitrary `{"key": number|string|bool|array|object}` map and pick out
//! the numbers, exactly as the Python did with `isinstance(v, (int, float))`.
//! A fixed `#[derive(Deserialize)]` struct would reject the older shapes and —
//! worse — a missing field would look like a zero. **Absent is not zero**: it is
//! this module's central rule (inherited from the script it replaces, and from
//! register C37), so the reader keeps "absent" and "0" distinguishable all the
//! way to the report.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// One parsed row: the timestamp plus every numeric metric it carried.
#[derive(Debug, Clone)]
pub struct Row {
    /// Raw `ts` string, kept verbatim so the window is reported as written.
    pub ts: String,
    /// Unix seconds parsed from `ts`; `None` when it does not parse.
    ///
    /// A row whose timestamp cannot be read is still COUNTED and still shown —
    /// dropping it would make an unreadable series look shorter rather than
    /// broken, which is the failure mode this project keeps hitting.
    pub t: Option<i64>,
    /// Numeric metrics only. Absent metrics are simply absent from this map.
    pub nums: BTreeMap<String, f64>,
    /// Whether this row is a reconstruction rather than a live observation.
    pub backfill: bool,
    /// Which file a reconstructed row came from. A string in the source data, so
    /// it is deliberately NOT in `nums` — but it is kept because the report names
    /// these files, and naming them is how a reader judges how weak a
    /// reconstructed history is (an older rotated log is weaker evidence).
    pub source: Option<String>,
}

/// The whole parsed series, plus what had to be skipped.
#[derive(Debug, Clone, Default)]
pub struct Series {
    pub rows: Vec<Row>,
    /// Number of lines that were not valid JSON. Reported, never silently lost.
    pub unparseable: usize,
}

/// Parse `YYYY-MM-DDTHH:MM:SSZ` (and the offset-less variant the backfill emits)
/// into Unix seconds, without pulling in a date library.
///
/// `chrono` is already a dependency, so this uses it — but the accepted formats
/// are exactly the two the writers produce, and anything else yields `None`
/// rather than a guess.
fn parse_ts(s: &str) -> Option<i64> {
    use chrono::{NaiveDateTime, TimeZone, Utc};

    // The live writer emits `...Z`; the backfill omits it. Both are UTC.
    let trimmed = s.strip_suffix('Z').unwrap_or(s);
    for fmt in ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            return Utc.from_utc_datetime(&naive).timestamp().into();
        }
    }
    None
}

/// Read and parse a metrics JSONL file.
///
/// Every line is attempted independently: one bad line does not abandon the
/// rest, and the count of bad lines is returned so the caller can report it.
pub fn load(path: &Path) -> std::io::Result<Series> {
    let text = std::fs::read_to_string(path)?;

    let mut series = Series::default();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            series.unparseable += 1;
            continue;
        };
        let Some(obj) = value.as_object() else {
            series.unparseable += 1;
            continue;
        };

        // A row is only usable if it carries a timestamp; the Python required
        // `r.get("ts")` truthy, and a row without one cannot be placed in time.
        let Some(ts) = obj.get("ts").and_then(|v| v.as_str()) else {
            continue;
        };

        let mut nums = BTreeMap::new();
        for (k, v) in obj {
            if k == "ts" || k == "source" || k == "ts_from" {
                continue;
            }
            // `isinstance(v, (int, float))` — booleans are NOT numbers here.
            // In JSON a bool is a distinct type from a number, and treating
            // `true` as 1 would invent a metric that does not exist.
            if let Some(n) = v.as_f64() {
                if v.is_boolean() {
                    continue;
                }
                nums.insert(k.clone(), n);
            }
        }

        series.rows.push(Row {
            ts: ts.to_string(),
            t: parse_ts(ts),
            nums,
            backfill: obj
                .get("backfill")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            source: obj
                .get("source")
                .and_then(|v| v.as_str())
                .map(str::to_string),
        });
    }

    // Chronological order, as the Python did before any statistics: a report
    // whose "first" and "last" are file order rather than time order is wrong in
    // a way that still looks plausible.
    series.rows.sort_by(|a, b| a.ts.cmp(&b.ts));
    Ok(series)
}

/// C's `%g` formatting, which is what the Python report used.
///
/// WHY THIS EXISTS RATHER THAN `{:9.4}`
///
/// The script this replaces formatted with `%9.4g` / `%+9.4g` — C's
/// significant-digit style. Rust has no equivalent: `{:9.4}` is FIXED-point, so
/// `1179` would render `1179.0000` where C renders `1179`, and `0.145614` would
/// render `0.1456` in both. The difference is not cosmetic: the operator reads
/// this table, and a column that suddenly grew four spurious decimal places on
/// integers is a change in meaning (an integer count rendered as a fraction).
///
/// Matching `%g` exactly also makes the differential test far stronger: it can
/// compare BYTE FOR BYTE against the retired implementation, so a subtle
/// difference in *any* field is caught, not only the ones a tolerant parser
/// happens to look at.
///
/// The algorithm is C's, verbatim:
///   * let P be the precision (number of significant digits) and X the decimal
///     exponent of the value in scientific form;
///   * if `X >= -4 && X < P` use fixed notation with `P-1-X` decimals;
///   * otherwise use scientific notation with `P-1` decimals;
///   * then (no `#` flag) strip trailing zeros and any trailing decimal point.
fn fmt_g(v: f64, precision: usize) -> String {
    if !v.is_finite() {
        // C prints `inf`/`nan`; these never occur in the metrics, but a panic
        // here would take down a nightly job, so they are rendered not crashed.
        return format!("{v}");
    }
    let p = precision.max(1);
    if v == 0.0 {
        return "0".to_string();
    }

    // Decimal exponent in scientific form: X such that v = d.ddd * 10^X.
    let x = v.abs().log10().floor() as i32;

    let s = if x >= -4 && x < p as i32 {
        let decimals = (p as i32 - 1 - x).max(0) as usize;
        format!("{:.*}", decimals, v)
    } else {
        let mantissa = p - 1;
        let s = format!("{:.*e}", mantissa, v);
        // Rust renders `1.5e3`; C renders `1.5e+03`. Normalise.
        match s.split_once('e') {
            Some((m, e)) => {
                let exp: i32 = e.parse().unwrap_or(0);
                format!("{m}e{}{:02}", if exp < 0 { "-" } else { "+" }, exp.abs())
            }
            None => s,
        }
    };

    // Strip trailing zeros, and a trailing point if it becomes bare.
    if s.contains('.') {
        let trimmed = s.trim_end_matches('0');
        let trimmed = trimmed.strip_suffix('.').unwrap_or(trimmed);
        return trimmed.to_string();
    }
    s
}

/// Render one number the way the Python report did, with width and sign.
fn fmt_field(v: f64, precision: usize, width: usize, plus: bool) -> String {
    let mut s = fmt_g(v, precision);
    if plus && !s.starts_with('-') {
        s.insert(0, '+');
    }
    if s.len() < width {
        s = format!("{}{}", " ".repeat(width - s.len()), s);
    }
    s
}

/// `{value:+.5g}` — `%g` with an explicit leading `+`, no width.
///
/// Separate from [`fmt_field`] because that one exists to reproduce a padded
/// COLUMN, while the gate block embeds a number mid-sentence where padding would
/// change the wording.
fn fmt_g_signed(v: f64, precision: usize) -> String {
    let s = fmt_g(v, precision);
    if s.starts_with('-') {
        s
    } else {
        format!("+{s}")
    }
}

/// Least-squares slope in units/day, or `None` with too few points.
///
/// Four points is the minimum the Python used and kept here deliberately: with
/// three, a slope is fit through noise and reads like a trend. This project has
/// already had to retract a published trend for exactly that reason.
pub fn slope_per_day(series: &[(i64, f64)]) -> Option<f64> {
    if series.len() < 4 {
        return None;
    }
    let t0 = series[0].0 as f64;
    let xs: Vec<f64> = series
        .iter()
        .map(|(t, _)| (*t as f64 - t0) / 86_400.0)
        .collect();
    let ys: Vec<f64> = series.iter().map(|(_, v)| *v).collect();
    let n = xs.len() as f64;
    let mx = xs.iter().sum::<f64>() / n;
    let my = ys.iter().sum::<f64>() / n;
    let denom: f64 = xs.iter().map(|x| (x - mx).powi(2)).sum();
    if denom == 0.0 {
        return None;
    }
    Some(
        xs.iter()
            .zip(&ys)
            .map(|(x, y)| (x - mx) * (y - my))
            .sum::<f64>()
            / denom,
    )
}

/// The verdict for one metric's series.
///
/// The rule is the Python's and it is the reason this module exists rather than
/// a naive "it went up": a slope only counts as a direction when the change
/// exceeds the series' own spread. `unreplicated` is stated in the label because
/// each row is ONE sample per night — there is no intra-night replication to
/// separate drift from measurement noise (register C80 measured sd=0.0013 on the
/// gate rate for an UNCHANGED store).
fn verdict(series: &[(i64, f64)]) -> String {
    if series.len() < 2 {
        return format!("N/A (n={})", series.len());
    }
    let first = series[0].1;
    let last = series[series.len() - 1].1;
    let delta = last - first;
    let vals: Vec<f64> = series.iter().map(|(_, v)| *v).collect();
    let spread = vals.iter().cloned().fold(f64::NEG_INFINITY, f64::max)
        - vals.iter().cloned().fold(f64::INFINITY, f64::min);

    match slope_per_day(series) {
        None => format!("N/A (n={})", series.len()),
        Some(sl) => {
            if delta.abs() < (spread * 0.5).max(1e-9) {
                format!("flat/noisy (n={})", series.len())
            } else if sl.abs() > 1e-9 {
                let dir = if sl > 0.0 { "RISING" } else { "FALLING" };
                format!("{dir} (n={}, unreplicated)", series.len())
            } else {
                format!("flat (n={})", series.len())
            }
        }
    }
}

/// Render the report.
///
/// Returns the text as a `String` rather than printing, so the differential test
/// can compare it against the retired Python script's output byte for byte.
pub fn render(series: &Series, full: bool, path: &Path) -> String {
    let mut out = String::new();
    let rows = &series.rows;
    if rows.is_empty() {
        out.push_str(&format!("no metrics rows in {}\n", path.display()));
        out.push_str("nothing to report — the series has not started or the path is wrong.\n");
        return out;
    }

    let live = rows.iter().filter(|r| !r.backfill).count();
    let back = rows.iter().filter(|r| r.backfill).count();
    out.push_str(&format!("metrics: {}\n", path.display()));
    let mut counts = format!(
        "  rows: {}  (live {} · backfilled {})",
        rows.len(),
        live,
        back
    );
    if series.unparseable > 0 {
        counts.push_str(&format!("  unparseable lines: {}", series.unparseable));
    }
    out.push_str(&counts);
    out.push('\n');

    let span_days = match (rows[0].t, rows[rows.len() - 1].t) {
        (Some(a), Some(b)) => (b - a) / 86_400,
        _ => 0,
    };
    out.push_str(&format!(
        "  window: {} -> {}  ({} day(s))\n",
        rows[0].ts,
        rows[rows.len() - 1].ts,
        span_days
    ));

    if back > 0 {
        // WHICH files the backfilled rows came from. The Python printed the
        // sorted, de-duplicated set, and it matters: a reconstruction from
        // `consolidation.log.4.gz` is an older, more-rotated source than one from
        // the live log, so naming them is how a reader judges how weak the
        // reconstructed history is. Found by the byte-exact differential — I had
        // only printed the caveat sentence and dropped the list.
        let mut srcs: Vec<&str> = rows
            .iter()
            .filter(|r| r.backfill)
            .filter_map(|r| r.source.as_deref())
            .collect();
        srcs.sort_unstable();
        srcs.dedup();
        out.push_str(&format!("  backfilled from: {}\n", srcs.join(", ")));
        out.push_str("  NOTE: backfilled rows are reconstructed, not observed live.\n");
    }
    if rows.len() < 4 {
        out.push_str(&format!(
            "  WARNING: only {} samples — no trend can be claimed yet.\n",
            rows.len()
        ));
    }

    // Collect per-metric series in first-appearance order of the metric name.
    let mut names: Vec<String> = Vec::new();
    let mut by_metric: BTreeMap<String, Vec<(i64, f64)>> = BTreeMap::new();
    for row in rows {
        let Some(t) = row.t else { continue };
        for (k, v) in &row.nums {
            if !by_metric.contains_key(k) {
                names.push(k.clone());
            }
            by_metric.entry(k.clone()).or_default().push((t, *v));
        }
    }

    if by_metric.is_empty() {
        out.push_str("  no numeric metrics found.\n");
        return out;
    }

    out.push_str(
        "\n  metric                          first ->      last    delta    slope/day   verdict\n",
    );
    out.push_str("  ");
    out.push_str(&"-".repeat(92));
    out.push('\n');

    // THE ORDER IS PART OF THE OUTPUT, and it is subtle.
    //
    // The Python was `for k in sorted(series, key=lambda k: -len(series[k]))`.
    // Python's `sorted` is STABLE, so metrics with the same sample count keep
    // their **insertion order** — which is the order they first appear in the
    // rows, i.e. the order in `names` below.
    //
    // My first version used a BTreeMap (alphabetical) and then added a name
    // tiebreaker, which reordered every tie. The byte-exact differential caught
    // it: `gate_rate` appeared where `sum_archived` was expected. A reordering is
    // not cosmetic here — the operator scans this table top-down, and the metrics
    // with the most samples (the ones you look at first) must stay at the top in
    // the order they were introduced.
    //
    // So: stable sort by descending count over first-appearance order.
    let mut order: Vec<(String, usize)> = names
        .iter()
        .map(|k| (k.clone(), by_metric[k].len()))
        .collect();
    // `sort_by` is stable in Rust, same as Python's `sorted` — and `sort_by_key`
    // is the idiomatic spelling of the same thing (`Reverse` gives descending).
    order.sort_by_key(|(_, count)| std::cmp::Reverse(*count));

    let mut watched: Vec<(String, Option<f64>, f64, usize)> = Vec::new();
    for (k, _n) in &order {
        let s = &by_metric[k];
        if s.len() < 2 {
            continue;
        }
        let first = s[0].1;
        let last = s[s.len() - 1].1;
        let delta = last - first;
        let sl = slope_per_day(s);
        let v = verdict(s);
        // The show/hide rule, ported EXACTLY — and the reason it is spelled out
        // rather than written as `sl.is_some()`:
        //
        // The Python was `if full or abs(delta) > 0 or sl:`, where `sl` is a
        // float or None. Python truthiness makes **`0.0` falsy**, so a metric
        // whose slope is exactly zero (a flat series: `hard_deleted` is 0 every
        // night) was HIDDEN. `sl.is_some()` reports `Some(0.0)` as true and shows
        // it — which is how the differential test caught this: Rust listed
        // `cons_memories_hard_deleted` and `sum_hard_deleted` while the reference
        // implementation omitted them.
        //
        // `is_some_and(|x| x != 0.0)` is the faithful translation of Python's
        // `or sl`. Getting it wrong is a silent difference in which metrics a
        // human sees, which is exactly the class of defect this port must not
        // introduce.
        let slope_is_truthy = sl.is_some_and(|x| x != 0.0);
        let show = full || delta.abs() > 0.0 || slope_is_truthy;
        if show {
            let sl_txt = match sl {
                Some(x) => fmt_field(x, 5, 11, true),
                None => format!("{:>11}", "n/a"),
            };
            out.push_str(&format!(
                "  {:<30} {} -> {}  {}  {}  {}\n",
                k,
                fmt_field(first, 4, 9, false),
                fmt_field(last, 4, 9, false),
                fmt_field(delta, 4, 9, true),
                sl_txt,
                v
            ));
        }
        if k.contains("gate") && (k.contains("rate") || k.contains("threshold")) {
            watched.push((k.clone(), sl, last, s.len()));
        }
    }

    // Threshold crossing — only where it is honest to state one.
    if let (Some(rate), Some(thr)) = (by_metric.get("gate_rate"), by_metric.get("gate_threshold")) {
        let th = thr[thr.len() - 1].1;
        let last_rate = rate[rate.len() - 1].1;
        let sl = slope_per_day(rate);
        out.push_str(&format!(
            "\n  gate: rate={:.6} threshold={} headroom={:.6} ({:.0}% of threshold)\n",
            last_rate,
            th,
            th - last_rate,
            100.0 * (th - last_rate) / th
        ));
        match sl {
            None => out.push_str(&format!(
                "    no crossing estimate: {} samples is too few for a slope\n",
                rate.len()
            )),
            Some(_) if last_rate >= th => {
                out.push_str("    ALREADY AT OR ABOVE THRESHOLD — the gate is failing\n")
            }
            Some(s) if s <= 0.0 => out.push_str(&format!(
                "    no crossing estimate: slope is {}/day (not rising)\n",
                fmt_g_signed(s, 5)
            )),
            Some(s) => {
                let days = (th - last_rate) / s;
                out.push_str(&format!(
                    "    at the observed slope ({s:+.5}/day, n={}): ~{:.1} days to threshold\n",
                    // NOTE: `{s:+.5}` here is FIXED-point, unlike the `%g` used
                    // everywhere else in this report — that difference is the
                    // reference implementation's, deliberately reproduced.
                    rate.len(),
                    days
                ));
                out.push_str(
                    "    CAVEAT: linear extrapolation from a short series. Treat as a \
                     prompt to look,\n            not as a forecast.\n",
                );
            }
        }
    }

    out
}

/// Entry point for `amem metrics --report`.
///
/// Returns a process exit code: 1 when there is nothing to report, so a caller
/// can distinguish "the series is empty" from "the report ran" — the Python's
/// behaviour, kept deliberately.
pub fn run_report(log: Option<PathBuf>, full: bool) -> i32 {
    let path = log.unwrap_or_else(default_log_path);
    match load(&path) {
        Ok(series) => {
            let text = render(&series, full, &path);
            print!("{text}");
            if series.rows.is_empty() { 1 } else { 0 }
        }
        Err(e) => {
            eprintln!("cannot read {}: {e}", path.display());
            1
        }
    }
}

/// `$AMEM_METRICS_LOG`, else `~/.local/state/amem/metrics.jsonl`.
///
/// The same default the shell script used, so the timer and the command agree
/// without configuration.
pub fn default_log_path() -> PathBuf {
    // Let-chains (edition 2024) keep this to one condition instead of nesting:
    // both the variable being present AND non-empty are required, because an
    // exported-but-empty `AMEM_METRICS_LOG` must fall through to the default
    // rather than resolving to an empty path.
    if let Ok(v) = std::env::var("AMEM_METRICS_LOG")
        && !v.is_empty()
    {
        return PathBuf::from(v);
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/".to_string());
    PathBuf::from(home).join(".local/state/amem/metrics.jsonl")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Write `jsonl` to a scratch file and load it.
    ///
    /// The path must be unique PER CALL, not per process: `std::process::id()`
    /// is shared by every test running in the same test binary, so parallel
    /// `cargo test` had all of these tests writing the same `metrics.jsonl` and
    /// reading each other's fixture. That produced 4–7 spurious failures under
    /// the default parallel runner while passing 10/10 with `--test-threads=1`
    /// (measured 2026-09-25). The atomic counter restores isolation, so the
    /// tests are correct under both runners.
    fn series_from(jsonl: &str) -> Series {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("amem-metrics-test-{}-{}", std::process::id(), n));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("metrics.jsonl");
        std::fs::write(&p, jsonl).unwrap();
        let s = load(&p).unwrap();
        let _ = std::fs::remove_file(&p);
        let _ = std::fs::remove_dir(&dir);
        s
    }

    /// ABSENT IS NOT ZERO — the rule the whole module is built around.
    ///
    /// A metric missing from a row must not become 0, and it must not become a
    /// sample either: the series for it simply has fewer points, which is what
    /// makes "n=" in the verdict honest.
    #[test]
    fn an_absent_metric_is_not_a_zero() {
        let s = series_from(
            r#"{"ts":"2026-09-24T00:00:00Z","gate_rate":0.1}
{"ts":"2026-09-24T01:00:00Z"}
{"ts":"2026-09-24T02:00:00Z","gate_rate":0.3}
"#,
        );
        assert_eq!(s.rows.len(), 3, "all three rows are kept");
        assert_eq!(
            s.rows[1].nums.get("gate_rate"),
            None,
            "the middle row carried no gate_rate; it must be ABSENT, not 0"
        );
        let pts: Vec<_> = s
            .rows
            .iter()
            .filter_map(|r| r.nums.get("gate_rate").map(|v| (r.t.unwrap(), *v)))
            .collect();
        assert_eq!(pts.len(), 2, "only two real samples exist");
    }

    /// A boolean is not a number. `{"flag": true}` must not yield a metric.
    #[test]
    fn a_boolean_is_not_captured_as_a_number() {
        let s = series_from(r#"{"ts":"2026-09-24T00:00:00Z","gate_ok":true,"cons_x":5}"#);
        assert!(
            !s.rows[0].nums.contains_key("gate_ok"),
            "a boolean must not be captured as a numeric metric: {:?}",
            s.rows[0].nums
        );
        assert_eq!(s.rows[0].nums.get("cons_x"), Some(&5.0));
    }

    /// An unparseable line is COUNTED, not dropped silently.
    #[test]
    fn an_unparseable_line_is_counted() {
        let s = series_from(
            r#"{"ts":"2026-09-24T00:00:00Z","a":1}
not json at all
{"ts":"2026-09-24T01:00:00Z","a":2}
"#,
        );
        assert_eq!(s.rows.len(), 2);
        assert_eq!(s.unparseable, 1, "the bad line must be reported");
    }

    /// Rows are ordered by time, not by file order.
    #[test]
    fn rows_are_sorted_by_timestamp() {
        let s = series_from(
            r#"{"ts":"2026-09-24T02:00:00Z","a":3}
{"ts":"2026-09-24T00:00:00Z","a":1}
{"ts":"2026-09-24T01:00:00Z","a":2}
"#,
        );
        assert_eq!(s.rows[0].ts, "2026-09-24T00:00:00Z");
        assert_eq!(s.rows[2].ts, "2026-09-24T02:00:00Z");
    }

    /// A slope is only fit from four points; a short series must not fabricate one.
    #[test]
    fn slope_needs_four_points() {
        let three = vec![(0i64, 1.0), (86_400, 2.0), (172_800, 3.0)];
        assert_eq!(slope_per_day(&three), None);
        let four = vec![(0i64, 1.0), (86_400, 2.0), (172_800, 3.0), (259_200, 4.0)];
        let s = slope_per_day(&four).expect("four rising points must give a slope");
        assert!((s - 1.0).abs() < 1e-9, "one unit per day, got {s}");
    }

    /// The verdict rule: a slope that does not beat the spread is NOISE.
    #[test]
    fn a_slope_inside_the_spread_is_reported_as_noise() {
        // Rises overall but swings wider than it climbs.
        let noisy = vec![
            (0i64, 10.0),
            (86_400, 1.0),
            (172_800, 10.0),
            (259_200, 1.0),
            (345_600, 11.0),
        ];
        let v = verdict(&noisy);
        assert!(
            v.contains("flat/noisy"),
            "a swing wider than the climb is noise, got {v:?}"
        );
    }

    /// A genuinely rising series is called RISING, and the label says it is
    /// unreplicated so it cannot be read as a validated trend.
    #[test]
    fn a_clean_rise_is_rising_and_says_unreplicated() {
        let rising = vec![(0i64, 1.0), (86_400, 2.0), (172_800, 3.0), (259_200, 4.0)];
        let v = verdict(&rising);
        assert!(v.contains("RISING"), "got {v:?}");
        assert!(v.contains("unreplicated"), "got {v:?}");
    }

    /// Nothing to report is its own outcome, said in words.
    #[test]
    fn an_empty_series_says_so() {
        let s = series_from("");
        assert!(s.rows.is_empty());
        let text = render(&s, false, Path::new("/nonexistent.jsonl"));
        assert!(text.contains("no metrics rows"), "got {text:?}");
    }

    /// The rendered report has one line per metric and no embedded control
    /// characters, so a model reading it can parse it.
    ///
    /// The gate block needs BOTH `gate_rate` and `gate_threshold` — my first
    /// version of this fixture carried only the rate and asserted the block
    /// rendered, which failed. The block is genuinely conditional (the reference
    /// implementation is `if thr and rate:`), so the fixture is what was wrong.
    #[test]
    fn the_report_is_one_line_per_metric() {
        let mut rows = String::new();
        for i in 0..6 {
            rows.push_str(&format!(
                "{{\"ts\":\"2026-09-2{}T00:00:00Z\",\"gate_rate\":0.{},\"gate_threshold\":0.17,\"other\":{}}}\n",
                i,
                i + 1,
                i
            ));
        }
        let s = series_from(&rows);
        let text = render(&s, false, Path::new("metrics.jsonl"));
        for line in text.lines() {
            assert!(
                !line.contains('\r') && !line.contains('\t'),
                "no control characters in a rendered line: {line:?}"
            );
        }
        assert!(
            text.contains("gate: rate="),
            "the gate block must render when both gate metrics are present:\n{text}"
        );
        assert!(
            text.contains("headroom="),
            "the gate block must state the headroom — that is the number the \
             operator acts on:\n{text}"
        );
    }

    /// A gate block with only ONE of the two metrics must NOT render a
    /// half-populated line: a headroom computed from a missing threshold is
    /// worse than no line at all.
    #[test]
    fn a_partial_gate_does_not_render_a_half_line() {
        let mut rows = String::new();
        for i in 0..6 {
            rows.push_str(&format!(
                "{{\"ts\":\"2026-09-2{}T00:00:00Z\",\"gate_rate\":0.{}}}\n",
                i,
                i + 1
            ));
        }
        let s = series_from(&rows);
        let text = render(&s, false, Path::new("metrics.jsonl"));
        assert!(
            !text.contains("headroom="),
            "no threshold was present, so no headroom may be claimed:\n{text}"
        );
        // But the metric itself is still reported in the table.
        assert!(text.contains("gate_rate"), "the metric row must still show");
    }
}
