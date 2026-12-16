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
