#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity_graph::GraphBuilder;

    /// A small graph with a name match, a description-only match, a substring
    /// trap ("Pipeline" must not answer "pi"), and a genuine relation.
    fn graph() -> (Vec<EntityRecord>, Vec<RelationRecord>) {
        let mut b = GraphBuilder::new();
        b.add_item(
            "item/a",
            &[
                (
                    "Pi".into(),
                    "TOOL".into(),
                    "An agent CLI tool launched from a shell script".into(),
                ),
                (
                    "Ollama".into(),
                    "TOOL".into(),
                    "The LLM provider pi uses".into(),
                ),
                (
                    "Agent Memory".into(),
                    "PROJECT".into(),
                    "Stores insights in redb".into(),
                ),
                (
                    "Pipeline".into(),
                    "CONCEPT".into(),
                    "An unrelated pipeline concept".into(),
                ),
            ],
            &[
                (
                    "Pi".into(),
                    "Ollama".into(),
                    "pi uses ollama as its provider".into(),
                    0.9,
                ),
                (
                    "Pi".into(),
                    "Agent Memory".into(),
                    "pi writes memories".into(),
                    0.7,
                ),
            ],
        );
        let (e, r, _) = b.finish();
        (e, r)
    }

    #[test]
    fn a_query_naming_an_entity_matches_it_by_name() {
        let (e, r) = graph();
        let ctx = context_for_query("pi", &e, &r, ReaderConfig::default());
        assert!(!ctx.is_empty(), "pi is in the graph");
        assert!(ctx.entities[0].name_match, "name match ranks first");
        assert_eq!(ctx.entities[0].entity.name, "Pi");
    }

    #[test]
    fn substring_matching_on_names_is_rejected() {
        // "pi" must not match "Pipeline": that is the class of false positive
        // that makes a lexical matcher useless.
        let (e, r) = graph();
        let ctx = context_for_query("pi", &e, &r, ReaderConfig::default());
        assert!(
            !ctx.entities.iter().any(|c| c.entity.name == "Pipeline"),
            "a substring of a name is not a name match"
        );
    }

    #[test]
    fn a_description_match_is_found_but_ranks_below_a_name_match() {
        let (e, r) = graph();
        // "provider" appears only in Ollama's description.
        let ctx = context_for_query("provider", &e, &r, ReaderConfig::default());
        assert!(!ctx.is_empty());
        assert!(!ctx.entities[0].name_match, "description-only match");
        assert_eq!(ctx.entities[0].entity.name, "Ollama");
    }

    #[test]
    fn unmatched_terms_are_reported_not_silently_dropped() {
        let (e, r) = graph();
        let ctx = context_for_query("pi zzzznotinthegraph", &e, &r, ReaderConfig::default());
        assert!(
            ctx.unmatched_terms
                .contains(&"zzzznotinthegraph".to_string())
        );
        assert!(!ctx.unmatched_terms.contains(&"pi".to_string()));
    }

    #[test]
    fn relations_returned_connect_only_shown_entities() {
        let (e, r) = graph();
        let ctx = context_for_query("pi", &e, &r, ReaderConfig::default());
        let shown: HashSet<String> = ctx
            .entities
            .iter()
            .map(|c| normalise(&c.entity.name))
            .collect();
        for rel in &ctx.relations {
            assert!(
                shown.contains(&rel.source) && shown.contains(&rel.target),
                "an edge to an unshown entity is noise"
            );
        }
    }

    #[test]
    fn a_query_of_only_stopwords_returns_nothing_rather_than_everything() {
        let (e, r) = graph();
        let ctx = context_for_query("how do the a of", &e, &r, ReaderConfig::default());
        assert!(ctx.is_empty(), "no terms -> no context, never a full dump");
    }

    #[test]
    fn a_descriptionless_entity_is_never_returned() {
        let mut b = GraphBuilder::new();
        b.add_item(
            "item/a",
            &[("ghost".into(), "CONCEPT".into(), "".into())],
            &[],
        );
        let (e, r, _) = b.finish();
        let ctx = context_for_query("ghost", &e, &r, ReaderConfig::default());
        assert!(
            ctx.is_empty(),
            "a name with no description adds a hop, not knowledge"
        );
    }

    #[test]
    fn the_reader_is_deterministic() {
        let (e, r) = graph();
        let a = context_for_query("pi agent memory provider", &e, &r, ReaderConfig::default());
        let b = context_for_query("pi agent memory provider", &e, &r, ReaderConfig::default());
        let an: Vec<_> = a.entities.iter().map(|c| c.entity.name.clone()).collect();
        let bn: Vec<_> = b.entities.iter().map(|c| c.entity.name.clone()).collect();
        assert_eq!(an, bn, "same store + same query must give the same answer");
    }

    #[test]
    fn render_produces_plain_text_with_both_sections() {
        let (e, r) = graph();
        let ctx = context_for_query("pi", &e, &r, ReaderConfig::default());
        let text = ctx.render();
        assert!(text.contains("Entities (typed, with descriptions):"));
        assert!(text.contains("[TOOL] Pi:"));
        if !ctx.relations.is_empty() {
            assert!(text.contains("Relationships:"));
            assert!(text.contains("->"));
        }
    }

    #[test]
    fn entity_by_name_uses_the_same_normalisation_as_the_graph() {
        let (e, _) = graph();
        assert!(
            entity_by_name("  PI ", &e).is_some(),
            "casing and spacing tolerated"
        );
        assert!(
            entity_by_name("agent-memory", &e).is_none(),
            "hyphen is a different name"
        );
    }

    #[test]
    fn neighbours_are_strongest_first() {
        let (_, r) = graph();
        let n = neighbours("Pi", &r, 10);
        assert_eq!(n.len(), 2);
        assert!(n[0].strength >= n[1].strength);
    }

    #[test]
    fn an_empty_graph_yields_empty_context() {
        let ctx = context_for_query("pi", &[], &[], ReaderConfig::default());
        assert!(ctx.is_empty());
    }

    /// F02 (Opus full review 2026-12-16): a code node whose key carries uppercase letters (every
    /// `Type::method`) must find its edges — `neighbours` used to lower-case the key.
    #[test]
    fn neighbours_match_code_nodes_with_uppercase_keys() {
        use crate::entity_graph::RelationRecord;
        let rel = RelationRecord {
            source: "demo-repo:crates/x/src/a.rs::Store".into(),
            target: "demo-repo:crates/x/src/a.rs::Store::open".into(),
            description: "contains".into(),
            kind: "contains".into(),
            ..Default::default()
        };
        let n = neighbours(
            "demo-repo:crates/x/src/a.rs::Store::open",
            std::slice::from_ref(&rel),
            10,
        );
        assert_eq!(n.len(), 1, "an uppercase code key must match its relation");
        assert_eq!(n[0].source, rel.source);
        // Control: a corpus name is still normalised (case-insensitive match).
        let corpus = RelationRecord {
            source: "pi".into(),
            target: "ollama".into(),
            description: "uses".into(),
            kind: "related".into(),
            ..Default::default()
        };
        assert_eq!(neighbours("Pi", &[corpus], 10).len(), 1);
    }
}
