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
