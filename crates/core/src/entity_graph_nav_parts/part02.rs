#[cfg(test)]
mod scope_tests {
    use super::*;

    fn ent(name: &str, items: &[&str]) -> EntityRecord {
        EntityRecord {
            name: name.to_string(),
            entity_type: "concept".to_string(),
            description: format!("{name} is a thing"),
            item_degree: items.len() as u32,
            items: items.iter().map(|s| s.to_string()).collect(),
            relation_degree: 0,
        }
    }

    fn rel(a: &str, b: &str, strength: f64) -> RelationRecord {
        RelationRecord {
            source: a.to_string(),
            target: b.to_string(),
            description: format!("{a} relates to {b}"),
            kind: "related".to_string(),
            strength,
            items: vec![format!("workspace/{a}")],
        }
    }

    fn graph() -> (Vec<EntityRecord>, Vec<RelationRecord>) {
        (
            vec![
                ent("amem", &["workspace/decisions/amem"]),
                ent("redb", &["amem/findings/redb"]),
                ent("demo-repo", &["workspace/decisions/demo-repo"]),
            ],
            vec![rel("amem", "redb", 0.9), rel("amem", "demo-repo", 0.4)],
        )
    }

    #[test]
    fn the_topic_is_matched_on_the_key_segment_not_a_substring() {
        let (e, r) = graph();
        // `work` must NOT match `workspace/...`: a prefix check on the segment, not `starts_with("work")`.
        let scoped = scope_graph(&e, &r, "work", ScopeMode::Topic);
        assert_eq!(scoped.in_scope, 0);
        assert!(scoped.entities.is_empty());
        let ws = scope_graph(&e, &r, "workspace", ScopeMode::Topic);
        assert_eq!(ws.in_scope, 2, "amem and demo-repo carry workspace items");
    }

    #[test]
    fn scope_topic_drops_out_of_topic_entities_and_the_edges_to_them() {
        let (e, r) = graph();
        let s = scope_graph(&e, &r, "workspace", ScopeMode::Topic);
        let names: Vec<&str> = s.entities.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, vec!["amem", "demo-repo"]);
        // amem→redb is dropped because redb is out of scope; amem→demo-repo survives.
        assert_eq!(s.relations.len(), 1);
        assert_eq!(s.relations[0].target, "demo-repo");
        assert_eq!((s.in_scope, s.total), (2, 3));
    }

    #[test]
    fn scope_all_keeps_everything_and_only_reorders() {
        let (e, r) = graph();
        let s = scope_graph(&e, &r, "workspace", ScopeMode::All);
        assert_eq!(
            s.entities.len(),
            3,
            "nothing may be dropped in the default mode"
        );
        assert_eq!(s.relations.len(), 2);
        // in-topic first, so a small `k` sees the topic before the rest
        assert_eq!(s.entities[0].name, "amem");
        assert_eq!(s.entities[1].name, "demo-repo");
        assert_eq!(s.entities[2].name, "redb");
    }

    #[test]
    fn an_unknown_scope_value_is_refused_rather_than_defaulted() {
        assert_eq!(ScopeMode::parse(None), Some(ScopeMode::All));
        assert_eq!(ScopeMode::parse(Some("topic")), Some(ScopeMode::Topic));
        assert_eq!(ScopeMode::parse(Some(" TOPIC ")), Some(ScopeMode::Topic));
        assert_eq!(
            ScopeMode::parse(Some("everything")),
            None,
            "a scope nobody honours must not be accepted"
        );
    }

    #[test]
    fn telemetry_keys_are_split_from_knowledge_in_the_coverage() {
        // DEF-004: `workspace/activity/...` rows are telemetry; the coverage counts knowledge only.
        assert!(is_telemetry_key(
            "workspace/activity/ledger/20261216/call_x"
        ));
        assert!(is_telemetry_key("workspace/activity/gate/20261216/abc"));
        assert!(!is_telemetry_key("workspace/decisions/something-20261216"));
        assert!(!is_telemetry_key("item/pi"));
        let all = vec![
            "workspace/activity/ledger/20261216/call_x".to_string(),
            "workspace/decisions/a".to_string(),
            "workspace/decisions/b".to_string(),
        ];
        let mut covered = std::collections::HashSet::new();
        covered.insert("workspace/decisions/a".to_string());
        covered.insert("workspace/activity/ledger/20261216/call_x".to_string());
        let (knowledge, telemetry, covered_knowledge) = coverage_split(&all, &covered);
        assert_eq!(knowledge, 2);
        assert_eq!(telemetry, 1);
        assert_eq!(
            covered_knowledge, 1,
            "a covered telemetry row must not count as knowledge"
        );
    }

    #[test]
    fn review_inbox_keys_are_not_knowledge_in_the_coverage() {
        // DEF-066: amem-hold/* is the withheld-conflict inbox (no vector/fulltext/graph node).
        let all = vec![
            "amem-hold/006bd6b329706849".to_string(),
            "workspace/decisions/a".to_string(),
            "amem-hold-lookalike/b".to_string(),
        ];
        let mut covered = std::collections::HashSet::new();
        covered.insert("amem-hold/006bd6b329706849".to_string());
        covered.insert("workspace/decisions/a".to_string());
        let (knowledge, telemetry, covered_knowledge) = coverage_split(&all, &covered);
        assert_eq!(knowledge, 2, "only the decision and the lookalike are knowledge");
        assert_eq!(telemetry, 0);
        assert_eq!(covered_knowledge, 1, "a covered inbox row is not covered knowledge");
        assert!(!is_telemetry_key("amem-hold/006bd6b329706849"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ent(name: &str, items: &[&str]) -> EntityRecord {
        EntityRecord {
            name: name.to_string(),
            entity_type: "concept".to_string(),
            description: format!("{name} is a thing"),
            item_degree: items.len() as u32,
            items: items.iter().map(|s| s.to_string()).collect(),
            relation_degree: 0,
        }
    }

    fn rel(a: &str, b: &str, strength: f64) -> RelationRecord {
        RelationRecord {
            source: a.to_string(),
            target: b.to_string(),
            description: format!("{a} relates to {b}"),
            kind: "related".to_string(),
            strength,
            items: vec![format!("workspace/{a}")],
        }
    }

    fn graph() -> (Vec<EntityRecord>, Vec<RelationRecord>) {
        (
            vec![
                ent("amem", &["workspace/decisions/amem"]),
                ent("/projects/amem", &["workspace/decisions/amem"]),
                ent("redb", &["amem/findings/redb"]),
                ent("isolated", &["misc/only"]),
            ],
            vec![rel("amem", "/projects/amem", 0.9), rel("amem", "redb", 0.4)],
        )
    }

    #[test]
    fn a_node_resolves_its_far_ends_so_the_walk_can_continue() {
        let (e, r) = graph();
        let v = node_view("amem", &e, &r, 1, 10).expect("amem exists");
        assert_eq!(v.neighbours.len(), 2);
        // strongest first, and the far end is a NAME not an opaque id — that is what makes it walkable
        assert_eq!(v.neighbours[0].other, "/projects/amem");
        assert_eq!(v.neighbours[0].direction, "out");
        assert!(!v.truncated);
    }

    #[test]
    fn unknown_and_isolated_are_different_answers() {
        let (e, r) = graph();
        assert!(
            node_view("does-not-exist", &e, &r, 1, 10).is_none(),
            "unknown → None"
        );
        let iso = node_view("isolated", &e, &r, 1, 10).expect("isolated exists");
        assert!(iso.neighbours.is_empty(), "isolated → Some with no edges");
    }

    #[test]
    fn depth_zero_does_not_pay_for_the_neighbourhood() {
        let (e, r) = graph();
        let v = node_view("amem", &e, &r, 0, 10).expect("exists");
        assert!(v.neighbours.is_empty());
    }

    #[test]
    fn a_truncated_neighbourhood_says_so() {
        let (e, r) = graph();
        let v = node_view("amem", &e, &r, 1, 1).expect("exists");
        assert_eq!(v.neighbours.len(), 1);
        assert!(v.truncated, "a limit that cut the answer must be visible");
    }

    #[test]
    fn a_path_is_found_by_name_and_carries_its_hops() {
        let (e, r) = graph();
        let p = shortest_path("redb", "/projects/amem", &e, &r, 3, 1000);
        assert!(p.found);
        assert_eq!(p.hops, 2);
        assert_eq!(p.nodes, vec!["redb", "amem", "/projects/amem"]);
    }

    #[test]
    fn no_path_and_stopped_searching_are_different_answers() {
        let (e, r) = graph();
        let far = shortest_path("isolated", "redb", &e, &r, 4, 1000);
        assert!(!far.found && !far.truncated, "genuinely unconnected");

        // The control: the same search started from a node that HAS edges, with a work cap too small to conclude
        // anything. The first version of this test started at `isolated` — a node with no edges never reaches the cap
        // and correctly reports `truncated: false`, so it proved nothing about the cap. Suspect the test first.
        let capped = shortest_path("amem", "lonely", &e, &r, 4, 1);
        assert!(
            capped.truncated,
            "a cap that stopped the search must not read as 'not found'"
        );
        assert!(!capped.found);
    }

    #[test]
    fn the_topic_list_is_derived_and_says_what_it_counts() {
        let (e, _) = graph();
        let t = topics(&e);
        let workspace = t
            .iter()
            .find(|x| x.topic == "workspace")
            .expect("workspace");
        assert_eq!(workspace.entities, 2);
        assert!(t.iter().any(|x| x.topic == "amem"));
        assert!(t.iter().any(|x| x.topic == "misc"));
    }
}
