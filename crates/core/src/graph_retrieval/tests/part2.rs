use super::*;

#[test]
fn multihop_candidate_cap_drops_and_counts() {
    let mut b = GraphBuilder::new();
    b.add_item(
        "item/s",
        &[("Sierra".into(), "CONCEPT".into(), "sierra".into())],
        &[],
    );
    let mut relations: Vec<(String, String, String, f64)> = Vec::new();
    for i in 0..7 {
        let name = format!("N{i:02}");
        b.add_item(
            &format!("item/n{i:02}"),
            &[(name.clone(), "CONCEPT".into(), format!("neighbour {i}"))],
            &[],
        );
        relations.push(("Sierra".into(), name, "s relates".into(), 0.5));
    }
    b.add_item(
        "item/s-rel",
        &[("Sierra".into(), "CONCEPT".into(), "sierra".into())],
        &relations,
    );
    let (e, r, _) = b.finish();
    let (items, stats) = graph_lane_items_with(
        "sierra",
        &e,
        &r,
        ReaderConfig::default(),
        LaneConfig {
            hops: 2,
            max_extra_candidates: 5,
            ..LaneConfig::default()
        },
    )
    .unwrap();
    let hop2_count = items.iter().filter(|i| i.hop == 2).count();
    assert_eq!(hop2_count, 5, "capped to max_extra_candidates");
    assert_eq!(stats.candidates_capped, 2, "7 candidates - 5 kept = 2");
    let hop1_count = items.iter().filter(|i| i.hop == 1).count();
    assert_eq!(
        hop1_count, 2,
        "item/s and item/s-rel: hop-1 candidates are never capped"
    );
}

#[test]
fn multihop_hub_contributes_no_items_but_bridges() {
    // S -- HUB -- FAR. HUB has item_degree=30 (> hub_item_limit=25), so
    // its own items are skipped, but it still bridges to FAR at hop 3.
    let mut b = GraphBuilder::new();
    b.add_item(
        "item/s",
        &[("Sierra".into(), "CONCEPT".into(), "sierra".into())],
        &[],
    );
    let mut hub_items: Vec<String> = Vec::new();
    for i in 0..30 {
        let key = format!("item/hub{i:02}");
        b.add_item(&key, &[("HUB".into(), "CONCEPT".into(), "hub".into())], &[]);
        hub_items.push(key);
    }
    b.add_item(
        "item/s-hub",
        &[
            ("Sierra".into(), "CONCEPT".into(), "sierra".into()),
            ("HUB".into(), "CONCEPT".into(), "hub".into()),
        ],
        &[("Sierra".into(), "HUB".into(), "s to hub".into(), 0.8)],
    );
    b.add_item(
        "item/far",
        &[
            ("HUB".into(), "CONCEPT".into(), "hub".into()),
            ("FAR".into(), "CONCEPT".into(), "far".into()),
        ],
        &[("HUB".into(), "FAR".into(), "hub to far".into(), 0.8)],
    );
    let (e, r, _) = b.finish();

    let (items3, stats3) = graph_lane_items_with(
        "sierra",
        &e,
        &r,
        ReaderConfig::default(),
        LaneConfig {
            hops: 3,
            hub_item_limit: 25,
            ..LaneConfig::default()
        },
    )
    .unwrap();
    assert!(
        !items3.iter().any(|i| hub_items.contains(&i.key)),
        "hub items must be absent"
    );
    assert!(
        stats3.hub_items_skipped >= 30,
        "hub_items_skipped={}",
        stats3.hub_items_skipped
    );
    let far = items3
        .iter()
        .find(|i| i.key == "item/far")
        .expect("hop-3 entity's items present despite the hop-2 hub");
    assert_eq!(far.hop, 3);
}

#[test]
fn multihop_strength_does_not_affect_selection() {
    let mut b1 = GraphBuilder::new();
    b1.add_item(
        "item/s",
        &[("Sierra".into(), "CONCEPT".into(), "sierra".into())],
        &[],
    );
    b1.add_item(
        "item/a",
        &[("Alfa".into(), "CONCEPT".into(), "a".into())],
        &[],
    );
    b1.add_item(
        "item/b",
        &[("Bravo".into(), "CONCEPT".into(), "b".into())],
        &[],
    );
    b1.add_item(
        "item/s-rel",
        &[("Sierra".into(), "CONCEPT".into(), "sierra".into())],
        &[
            ("Sierra".into(), "Alfa".into(), "s to a".into(), 0.1),
            ("Sierra".into(), "Bravo".into(), "s to b".into(), 0.9),
        ],
    );
    let (e1, r1, _) = b1.finish();

    let mut b2 = GraphBuilder::new();
    b2.add_item(
        "item/s",
        &[("Sierra".into(), "CONCEPT".into(), "sierra".into())],
        &[],
    );
    b2.add_item(
        "item/a",
        &[("Alfa".into(), "CONCEPT".into(), "a".into())],
        &[],
    );
    b2.add_item(
        "item/b",
        &[("Bravo".into(), "CONCEPT".into(), "b".into())],
        &[],
    );
    b2.add_item(
        "item/s-rel",
        &[("Sierra".into(), "CONCEPT".into(), "sierra".into())],
        &[
            ("Sierra".into(), "Alfa".into(), "s to a".into(), 0.9),
            ("Sierra".into(), "Bravo".into(), "s to b".into(), 0.1),
        ],
    );
    let (e2, r2, _) = b2.finish();

    let lane = LaneConfig {
        hops: 2,
        per_entity_fanout: 1,
        ..LaneConfig::default()
    };
    let (items1, stats1) =
        graph_lane_items_with("sierra", &e1, &r1, ReaderConfig::default(), lane).unwrap();
    let (items2, stats2) =
        graph_lane_items_with("sierra", &e2, &r2, ReaderConfig::default(), lane).unwrap();
    assert_eq!(items1, items2, "swapping strength must not change output");
    assert_eq!(stats1, stats2);
}

#[test]
fn multihop_deterministic_under_input_permutation() {
    let (e, r) = bridge_graph();
    let mut e_rev = e.clone();
    e_rev.reverse();
    let mut r_rev = r.clone();
    r_rev.reverse();

    for hops in 1..=3u8 {
        let lane = LaneConfig {
            hops,
            ..LaneConfig::default()
        };
        let (a, sa) =
            graph_lane_items_with("xray yankee", &e, &r, ReaderConfig::default(), lane).unwrap();
        let (b, sb) =
            graph_lane_items_with("xray yankee", &e_rev, &r_rev, ReaderConfig::default(), lane)
                .unwrap();
        assert_eq!(a, b, "hops={hops}");
        assert_eq!(sa, sb, "hops={hops}");
    }
}

#[test]
fn relmatch_relation_text_surfaces_an_item_no_entity_reaches() {
    let (e, r) = rel_graph();
    let (on, stats) = graph_lane_items_with(
        "rollback cron",
        &e,
        &r,
        ReaderConfig::default(),
        rel_lane(true),
    )
    .unwrap();
    let item = on
        .iter()
        .find(|i| i.key == "item/r")
        .unwrap_or_else(|| panic!("item/r must be reached by the relation: {on:#?}"));
    assert_eq!(item.relation_count, 1);
    assert_eq!(item.via_relations.len(), 1);
    assert!(item.via_relations[0].contains("rollback"));
    assert!(item.matched_entities.is_empty());
    assert_eq!((item.hop, item.seed_count), (1, 0));
    assert!(item.path.is_empty());
    assert_eq!(stats.relations.relations_matched, 1);

    let (off, off_stats) = graph_lane_items_with(
        "rollback cron",
        &e,
        &r,
        ReaderConfig::default(),
        rel_lane(false),
    )
    .unwrap();
    assert!(off.is_empty(), "relations off: nothing reaches item/r");
    assert_eq!(off_stats.relations, RelationMatchStats::default());
}

/// The acceptance test. A matcher that accepts ANY single term passes the
/// positive case above and matches nearly every off-topic query; this
/// one-term query must match nothing under the default `min_terms`.
#[test]
fn relmatch_single_term_does_not_match() {
    let (e, r) = rel_graph();
    let cfg = rel_lane(true);
    let (matched, stats) = match_relations("rollback", &r, &cfg);
    assert!(matched.is_empty(), "{matched:#?}");
    assert_eq!(stats.relations_matched, 0);
    let (items, lane_stats) =
        graph_lane_items_with("rollback", &e, &r, ReaderConfig::default(), cfg).unwrap();
    assert!(items.is_empty(), "{items:#?}");
    assert_eq!(lane_stats.relations.relations_matched, 0);
}

#[test]
fn relmatch_common_term_is_ignored_and_counted() {
    let mut b = GraphBuilder::new();
    let mut relations: Vec<(String, String, String, f64)> = Vec::new();
    for i in 0..100 {
        relations.push((
            format!("E{i:03}"),
            format!("E{:03}", i + 1),
            format!("service link{i}"),
            0.8,
        ));
    }
    relations.push(("E000".into(), "E002".into(), "service rollback".into(), 0.8));
    let entities: Vec<(String, String, String)> = (0..=101)
        .map(|i| (format!("E{i:03}"), "CONCEPT".to_string(), "e".to_string()))
        .collect();
    b.add_item("item/all", &entities, &relations);
    let (_, r, _) = b.finish();
    assert_eq!(r.len(), 101);

    let (matched, stats) = match_relations("service rollback", &r, &LaneConfig::default());
    assert_eq!(stats.terms, 2);
    assert_eq!(
        stats.common_terms_ignored, 1,
        "'service' is in every relation"
    );
    assert!(
        matched.is_empty(),
        "one surviving term cannot match: {matched:#?}"
    );
    assert_eq!(stats.relations_matched, 0);
}

#[test]
fn relmatch_endpoint_keys_match_what_connects_x_to_y() {
    let mut b = GraphBuilder::new();
    b.add_item(
        "item/p",
        &[
            ("Pi".into(), "TOOL".into(), "an agent CLI".into()),
            ("Ollama".into(), "TOOL".into(), "an LLM provider".into()),
        ],
        &[("Pi".into(), "Ollama".into(), "uses as provider".into(), 0.9)],
    );
    let (_, r, _) = b.finish();
    let (matched, _) = match_relations("pi ollama", &r, &rel_lane(true));
    assert_eq!(matched.len(), 1);
    assert_eq!(
        matched[0].matched_terms,
        vec!["pi".to_string(), "ollama".to_string()]
    );
    assert!(
        !matched[0].description.contains("pi"),
        "matched on the endpoint keys alone"
    );
}

#[test]
fn relmatch_zero_evidence_relation_is_skipped_and_counted() {
    let (e, mut r) = rel_graph();
    // GraphBuilder never produces a zero-item relation; mutate one in.
    r[0].items.clear();
    let cfg = rel_lane(true);
    let (matched, stats) = match_relations("rollback cron", &r, &cfg);
    assert!(matched.is_empty());
    assert_eq!(stats.zero_evidence_skipped, 1);
    assert_eq!(stats.relations_matched, 1);
    let (items, lane_stats) =
        graph_lane_items_with("rollback cron", &e, &r, ReaderConfig::default(), cfg).unwrap();
    assert!(items.is_empty());
    assert_eq!(lane_stats.relations.zero_evidence_skipped, 1);
}

#[test]
fn relmatch_off_is_identical_to_the_one_hop_reference() {
    let (e, r) = relation_rich_graph();
    for query in [
        "pi ollama",
        "pi",
        "rollback cron",
        "ollama provider",
        "zzzz",
    ] {
        let (got, stats) = graph_lane_items_with(
            query,
            &e,
            &r,
            ReaderConfig::default(),
            LaneConfig {
                hops: 1,
                relation_targets: false,
                relation_max_term_df_share: 1.0,
                ..LaneConfig::default()
            },
        )
        .unwrap();
        let reference = one_hop_reference(query, &e, &r, ReaderConfig::default());
        assert_eq!(got.len(), reference.len(), "query={query:?}");
        for (g, (key, matched, count)) in got.iter().zip(reference.iter()) {
            assert_eq!(&g.key, key, "query={query:?}");
            assert_eq!(&g.matched_entities, matched, "query={query:?}");
            assert_eq!(&g.entity_count, count, "query={query:?}");
            assert_eq!(g.hop, 1, "query={query:?}");
            assert!(g.via_relations.is_empty(), "query={query:?}");
            assert_eq!(g.relation_count, 0, "query={query:?}");
        }
        assert_eq!(stats.relations, RelationMatchStats::default());
    }
}

#[test]
fn relmatch_entity_candidates_survive_when_relations_on() {
    let (e, r) = relation_rich_graph();
    for query in [
        "pi ollama",
        "pi",
        "ollama provider",
        "rollback cron",
        "pi calls ollama",
        "zzzz",
    ] {
        let keys = |on: bool| -> BTreeSet<String> {
            graph_lane_items_with(query, &e, &r, ReaderConfig::default(), rel_lane(on))
                .unwrap()
                .0
                .into_iter()
                .map(|i| i.key)
                .collect()
        };
        let (off, on) = (keys(false), keys(true));
        assert!(
            on.is_superset(&off),
            "query={query:?} off={off:?} on={on:?}"
        );
    }
    // The control: relations on really does add something here.
    let (items, _) = graph_lane_items_with(
        "rollback cron",
        &e,
        &r,
        ReaderConfig::default(),
        rel_lane(true),
    )
    .unwrap();
    assert!(items.iter().any(|i| i.key == "item/r"));
}
