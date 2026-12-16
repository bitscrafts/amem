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
