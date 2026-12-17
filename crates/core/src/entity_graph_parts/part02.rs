#[cfg(test)]
mod tests {
    use super::*;

    fn e(name: &str, ty: &str, d: &str) -> (String, String, String) {
        (name.into(), ty.into(), d.into())
    }
    fn r(s: &str, t: &str, d: &str, st: f64) -> (String, String, String, f64) {
        (s.into(), t.into(), d.into(), st)
    }

    #[test]
    fn graph_key_keeps_code_case_and_lowers_corpus_names() {
        assert_eq!(graph_key("Redb"), "redb");
        assert_eq!(graph_key("Agent-Memory Service"), "agent-memory service");
        assert_eq!(
            graph_key("demo-repo:crates/demo-repo-graph/src/cache.rs::Widget"),
            "demo-repo:crates/demo-repo-graph/src/cache.rs::Widget"
        );
        assert_eq!(
            graph_key("demo:crates/demo/src/gadgets.rs::gadgets::widget"),
            "demo:crates/demo/src/gadgets.rs::gadgets::widget"
        );
        assert!(is_code_node("demo:crates/demo/src/lib.rs"));
        assert!(!is_code_node("redb"));
        assert!(!is_code_node("/projects/amem"));
    }

    #[test]
    fn normalise_preserves_meaningful_separators() {
        // Real names in this corpus that must NOT collapse into each other.
        assert_eq!(
            normalise("  Agent-Memory   Service "),
            "agent-memory service"
        );
        assert_ne!(normalise("agent-memory"), normalise("agent memory"));
        assert_eq!(normalise("PI 0.2.0"), "pi 0.2.0");
        assert_eq!(normalise("\"Pidag\""), "pidag");
        assert_eq!(normalise("C++"), "c++");
        assert_eq!(normalise("   "), "");
    }

    #[test]
    fn the_same_entity_from_two_items_merges_into_one_node() {
        let mut b = GraphBuilder::new();
        b.add_item("item/a", &[e("AMEM", "PROJECT", "the memory service")], &[]);
        b.add_item("item/b", &[e("amem", "PROJECT", "REST on port 7420")], &[]);
        let (ents, _, stats) = b.finish();
        assert_eq!(stats.entities, 1, "one node, not two near-duplicates");
        assert_eq!(ents[0].item_degree, 2);
        assert_eq!(ents[0].items, vec!["item/a", "item/b"]);
        // Both descriptions are retained: the second is extra evidence.
        assert!(ents[0].description.contains("memory service"));
        assert!(ents[0].description.contains("port 7420"));
        assert_eq!(ents[0].name, "AMEM", "first mention wins the display name");
    }

    #[test]
    fn a_relation_to_an_unknown_entity_is_dropped_and_counted() {
        let mut b = GraphBuilder::new();
        b.add_item(
            "item/a",
            &[e("amem", "PROJECT", "memory service")],
            &[r("amem", "ghost", "mentions", 0.9)],
        );
        let (_, rels, stats) = b.finish();
        assert!(rels.is_empty(), "no edge to a node that does not exist");
        assert_eq!(stats.dangling_dropped, 1, "and it is reported, not silent");
        assert_eq!(stats.isolated_entities, 1, "amem has no surviving relation");
    }

    #[test]
    fn the_strongest_claim_wins_for_one_edge() {
        let mut b = GraphBuilder::new();
        b.add_item(
            "item/a",
            &[e("pi", "TOOL", "cli"), e("ollama", "TOOL", "provider")],
            &[r("pi", "ollama", "uses as provider", 0.4)],
        );
        b.add_item(
            "item/b",
            &[e("PI", "TOOL", "cli"), e("OLLAMA", "TOOL", "provider")],
            &[r("PI", "OLLAMA", "uses as provider", 0.9)],
        );
        let (_, rels, _) = b.finish();
        assert_eq!(rels.len(), 1, "same pair + same description = one edge");
        assert!((rels[0].strength - 0.9).abs() < 1e-9);
        assert_eq!(rels[0].items.len(), 2, "both items are evidence");
    }

    #[test]
    fn distinct_descriptions_are_distinct_edges() {
        let mut b = GraphBuilder::new();
        b.add_item(
            "item/a",
            &[e("pi", "TOOL", "cli"), e("claude", "TOOL", "cli")],
            &[
                r("pi", "claude", "both are agent CLIs", 0.8),
                r("pi", "claude", "both launch from a shell script", 0.7),
            ],
        );
        let (_, rels, _) = b.finish();
        assert_eq!(rels.len(), 2, "a multi-edge keeps both claims");
    }

    #[test]
    fn self_loops_are_rejected() {
        let mut b = GraphBuilder::new();
        b.add_item(
            "item/a",
            &[e("amem", "PROJECT", "memory service")],
            &[r("amem", "AMEM", "is itself", 1.0)],
        );
        let (_, rels, _) = b.finish();
        assert!(
            rels.is_empty(),
            "normalisation collapses the pair to a self-loop"
        );
    }

    #[test]
    fn degrees_count_relations_not_occurrences() {
        let mut b = GraphBuilder::new();
        b.add_item(
            "item/a",
            &[
                e("pi", "TOOL", "cli"),
                e("ollama", "TOOL", "provider"),
                e("claude", "TOOL", "cli"),
            ],
            &[
                r("pi", "ollama", "uses", 0.9),
                r("pi", "claude", "sibling", 0.8),
            ],
        );
        let (ents, _, _) = b.finish();
        let pi = ents.iter().find(|e| e.name == "pi").expect("pi node");
        let ollama = ents
            .iter()
            .find(|e| e.name == "ollama")
            .expect("ollama node");
        assert_eq!(pi.relation_degree, 2);
        assert_eq!(ollama.relation_degree, 1);
    }

    #[test]
    fn an_empty_item_contributes_nothing_but_does_not_panic() {
        let mut b = GraphBuilder::new();
        b.add_item("item/a", &[], &[]);
        let (ents, rels, stats) = b.finish();
        assert!(ents.is_empty() && rels.is_empty());
        assert_eq!(stats.entities, 0);
    }

    #[test]
    fn is_described_rejects_a_descriptionless_node() {
        let with = EntityRecord {
            name: "amem".into(),
            description: "the memory service".into(),
            ..Default::default()
        };
        let without = EntityRecord {
            name: "amem".into(),
            ..Default::default()
        };
        assert!(with.is_described());
        assert!(
            !without.is_described(),
            "a name alone adds a hop, not knowledge"
        );
    }

    #[test]
    fn an_incremental_merge_over_a_seeded_builder_matches_a_full_rebuild() {
        // DEF-005: the incremental path (seed with the existing graph, fold the new items) must equal
        // the full rebuild over every item. A graph already holding item/a + item/b, then item/c and
        // item/d folded in, compares byte-for-byte with one builder fed all four.
        let items = [
            (
                "item/a",
                vec![
                    e("Pi", "TOOL", "an agent CLI"),
                    e("Ollama", "TOOL", "the provider"),
                ],
                vec![r("Pi", "Ollama", "pi uses ollama", 0.6)],
            ),
            (
                "item/b",
                vec![
                    e("Pi", "TOOL", "wraps llama.cpp"),
                    e("llama.cpp", "TOOL", "local inference"),
                ],
                vec![r("Pi", "llama.cpp", "pi runs local models", 0.7)],
            ),
            (
                "item/c",
                vec![
                    e("Ollama", "TOOL", "cloud and local"),
                    e("llama.cpp", "TOOL", "GGUF"),
                ],
                vec![r("Ollama", "llama.cpp", "ollama wraps llama.cpp", 0.5)],
            ),
            (
                "item/d",
                vec![
                    e("Pi", "TOOL", "an agent CLI"),
                    e("Hermes", "TOOL", "the agent"),
                ],
                vec![r("Hermes", "Pi", "hermes drives pi", 0.9)],
            ),
        ];
        let mut full = GraphBuilder::new();
        for (k, es, rs) in &items {
            full.add_item(k, es, rs);
        }
        let (fe, fr, fs) = full.finish();

        let mut first = GraphBuilder::new();
        for (k, es, rs) in &items[..2] {
            first.add_item(k, es, rs);
        }
        let (be, br, _) = first.finish();
        let mut inc = GraphBuilder::from_graph(&be, &br);
        for (k, es, rs) in &items[2..] {
            inc.add_item(k, es, rs);
        }
        let (ie, ir, is) = inc.finish();

        assert_eq!(
            format!("{fe:?}"),
            format!("{ie:?}"),
            "entities must match a full rebuild"
        );
        assert_eq!(
            format!("{fr:?}"),
            format!("{ir:?}"),
            "relations must match a full rebuild"
        );
        assert_eq!(fs, is, "stats must match");
    }
}
