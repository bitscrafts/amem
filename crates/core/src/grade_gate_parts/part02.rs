#[cfg(test)]
mod tests {
    use super::*;

    /// T4.1: swap=true means the graph arm was presented as "A", so `base`
    /// (the literal A-score) is really graph's score and vice versa. A
    /// fixture with A=9/B=1 (i.e. base=9, graph=1 as READ from the file) must
    /// report a GRAPH gain, not a base gain -- the naive ingest (ignore
    /// `swap`, read the fields at face value) would report the opposite.
    #[test]
    fn ingest_applies_the_swap_mapping() {
        let lines = vec![ScoreLine {
            id: 0,
            base: 9.0,
            graph: 1.0,
            swap: true,
        }];
        let mut is_clean = HashMap::new();
        is_clean.insert(0, true);
        let report = ingest_scores(&lines, &is_clean);
        assert_eq!(report.clean.judged, 1);
        assert!(
            report.clean.gain > 0.0,
            "graph must win once swap is applied, got gain={}",
            report.clean.gain
        );
        assert_eq!(report.clean.mean_graph, 9.0, "resolved graph score");
        assert_eq!(report.clean.mean_base, 1.0, "resolved base score");

        // The naive (unswapped) reading is the exact failure mode this test
        // exists to catch: it would see base=9 > graph=1 and call it a base win.
        let naive_pairs = vec![(9.0_f64, 1.0_f64)];
        let naive = fold_stats(&naive_pairs);
        assert!(naive.gain < 0.0, "sanity: the naive reading IS inverted");
    }

    #[test]
    fn ingest_reports_clean_population_and_verdict() {
        // 40 questions; only the CLEAN ones (ids 0..10) get scored, with a
        // gain comfortably over the +0.5 bar.
        let mut is_clean = HashMap::new();
        for id in 0..40usize {
            is_clean.insert(id, id < 10);
        }
        let mut lines = Vec::new();
        for id in 0..40usize {
            lines.push(ScoreLine {
                id,
                base: 5.0,
                graph: if id < 10 { 7.0 } else { 5.0 },
                swap: false,
            });
        }
        let report = ingest_scores(&lines, &is_clean);
        assert_eq!(report.clean_total, 10);
        assert_eq!(report.clean.judged, 10);
        assert!((report.clean.gain - 2.0).abs() < 1e-9);
        assert_eq!(
            verdict(&report.clean),
            "PASS -- the context improves answers by the pre-registered margin"
        );
        assert!(report.enough_clean_judged());

        // Fewer than half the CLEAN questions judged -> not enough.
        let sparse_lines: Vec<ScoreLine> = lines.iter().take(3).copied().collect();
        let sparse = ingest_scores(&sparse_lines, &is_clean);
        assert_eq!(sparse.clean_total, 10);
        assert_eq!(sparse.clean.judged, 3);
        assert!(!sparse.enough_clean_judged());
    }

    #[test]
    fn ingest_reports_fail_when_gain_is_below_bar_or_negative() {
        let mut is_clean = HashMap::new();
        is_clean.insert(0, true);
        let lines = vec![ScoreLine {
            id: 0,
            base: 5.0,
            graph: 4.0,
            swap: false,
        }];
        let report = ingest_scores(&lines, &is_clean);
        assert_eq!(
            verdict(&report.clean),
            "FAIL -- the context makes answers WORSE"
        );
    }

    fn lane_item(key: &str, hop: u8, matched: &[&str], path: &[&str]) -> GraphLaneRetrieved {
        use crate::types::{MemoryScope, Metadata};
        GraphLaneRetrieved {
            item: MemoryItem {
                key: key.to_string(),
                content: format!("content for {key}"),
                metadata: Metadata {
                    topic: "t".to_string(),
                    related_topics: vec![],
                    tags: vec![],
                    scope: MemoryScope::Topic("t".to_string()),
                    timestamp: chrono::Utc::now(),
                    importance: 0.5,
                },
            },
            matched_entities: matched.iter().map(|s| s.to_string()).collect(),
            entity_count: matched.len(),
            hop,
            seed_count: matched.len(),
            path: path.iter().map(|s| s.to_string()).collect(),
            via_relations: vec![],
            relation_count: 0,
        }
    }

    #[test]
    fn lane_material_starts_with_base_and_excludes_base_keys() {
        let base_material = "BASE MATERIAL HERE";
        let base_keys: HashSet<String> = ["a".to_string(), "b".to_string()].into_iter().collect();
        let ranked = vec![
            lane_item("a", 1, &["A"], &["A"]),
            lane_item("c", 2, &["N"], &["A", "N"]),
            lane_item("d", 1, &["D"], &["D"]),
        ];

        let out = build_lane_material(base_material, &base_keys, &ranked, 4);
        assert!(out.starts_with(base_material));
        assert!(out.contains("[item c]"));
        assert!(out.contains("[item d]"));
        assert!(!out.contains("[item a]"));

        let empty = build_lane_material(base_material, &base_keys, &[], 4);
        assert_eq!(
            empty,
            format!("{base_material}\n\nGRAPH LANE ITEMS:\n(none)\n")
        );
    }

    #[test]
    fn lane_material_caps_at_k_lane() {
        let base_material = "BASE";
        let base_keys: HashSet<String> = HashSet::new();
        let ranked = vec![
            lane_item("a", 1, &["A"], &["A"]),
            lane_item("b", 1, &["B"], &["B"]),
            lane_item("c", 1, &["C"], &["C"]),
        ];
        let out = build_lane_material(base_material, &base_keys, &ranked, 2);
        assert!(out.contains("[item a]"));
        assert!(out.contains("[item b]"));
        assert!(!out.contains("[item c]"), "k_lane=2 must cap the output");
    }

    #[test]
    fn fold_stats_of_empty_is_zero_not_a_panic() {
        let stats = fold_stats(&[]);
        assert_eq!(stats.judged, 0);
        assert_eq!(stats.gain, 0.0);
        assert_eq!(
            verdict(&stats),
            "FAIL -- no CLEAN questions were judged; the gate cannot be computed"
        );
    }
}
