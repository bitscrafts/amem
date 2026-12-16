use super::*;

#[test]
fn union_deduplicates_and_counts_entities_per_item() {
    let (e, r) = graph();
    let items = graph_lane_items("pi ollama", &e, &r, ReaderConfig::default());
    let keys: Vec<&str> = items.iter().map(|i| i.key.as_str()).collect();
    assert!(keys.contains(&"item/a"));
    assert!(keys.contains(&"item/b"));
    assert!(keys.contains(&"item/c"));
    assert_eq!(keys.len(), 3, "no duplicates");

    let a = items.iter().find(|i| i.key == "item/a").unwrap();
    assert_eq!(a.entity_count, 2, "both Pi and Ollama reference item/a");
    assert_eq!(
        a.matched_entities,
        vec!["Ollama".to_string(), "Pi".to_string()]
    );

    let b = items.iter().find(|i| i.key == "item/b").unwrap();
    assert_eq!(b.entity_count, 1);
    assert_eq!(b.matched_entities, vec!["Pi".to_string()]);
}

#[test]
fn higher_entity_count_ranks_first() {
    let (e, r) = graph();
    let items = graph_lane_items("pi ollama", &e, &r, ReaderConfig::default());
    assert_eq!(
        items[0].key, "item/a",
        "entity_count=2 ranks above entity_count=1"
    );
}

#[test]
fn an_entity_with_no_items_contributes_nothing() {
    let mut b = GraphBuilder::new();
    // A description-bearing entity with an empty items list cannot occur
    // through GraphBuilder::add_item (every entity is added because an
    // item mentioned it), so this exercises the union logic directly:
    // an entity that matches but whose `.items` is empty must not
    // appear as, or contribute, any candidate key.
    b.add_item(
        "item/a",
        &[("Ghost".into(), "CONCEPT".into(), "haunts nothing".into())],
        &[],
    );
    let (mut e, r, _) = b.finish();
    e[0].items.clear();
    let items = graph_lane_items("ghost", &e, &r, ReaderConfig::default());
    assert!(
        items.is_empty(),
        "an entity with no items unions to nothing"
    );
}

#[test]
fn deterministic_across_repeated_calls() {
    let (e, r) = graph();
    let a = graph_lane_items("pi ollama", &e, &r, ReaderConfig::default());
    let b = graph_lane_items("pi ollama", &e, &r, ReaderConfig::default());
    let ak: Vec<&str> = a.iter().map(|i| i.key.as_str()).collect();
    let bk: Vec<&str> = b.iter().map(|i| i.key.as_str()).collect();
    assert_eq!(ak, bk);
}

#[test]
fn a_query_matching_nothing_unions_to_nothing() {
    let (e, r) = graph();
    let items = graph_lane_items("zzzznotinthegraph", &e, &r, ReaderConfig::default());
    assert!(items.is_empty());
}

#[test]
fn rank_retrieved_orders_by_entity_count_then_importance_then_recency() {
    let higher_count = GraphLaneRetrieved {
        item: test_item("low-importance-but-2-entities", 0.1, 0),
        matched_entities: vec!["A".into(), "B".into()],
        entity_count: 2,
        hop: 1,
        seed_count: 2,
        path: vec!["A".into()],
        via_relations: vec![],
        relation_count: 0,
    };
    let more_important = GraphLaneRetrieved {
        item: test_item("high-importance-1-entity", 0.9, 0),
        matched_entities: vec!["A".into()],
        entity_count: 1,
        hop: 1,
        seed_count: 1,
        path: vec!["A".into()],
        via_relations: vec![],
        relation_count: 0,
    };
    let more_recent = GraphLaneRetrieved {
        item: test_item("recent-1-entity", 0.1, 100),
        matched_entities: vec!["A".into()],
        entity_count: 1,
        hop: 1,
        seed_count: 1,
        path: vec!["A".into()],
        via_relations: vec![],
        relation_count: 0,
    };
    let ranked = rank_retrieved(vec![
        more_important.clone(),
        more_recent.clone(),
        higher_count.clone(),
    ]);
    assert_eq!(
        ranked[0].item.key, "low-importance-but-2-entities",
        "entity_count wins first"
    );
    assert_eq!(
        ranked[1].item.key, "high-importance-1-entity",
        "then importance"
    );
    assert_eq!(ranked[2].item.key, "recent-1-entity");
}

#[test]
fn multihop_hop2_reaches_a_bridge_item_hop1_cannot() {
    let (e, r) = bridge_graph();

    let (items1, _) = graph_lane_items_with(
        "xray yankee",
        &e,
        &r,
        ReaderConfig::default(),
        LaneConfig {
            hops: 1,
            ..LaneConfig::default()
        },
    )
    .unwrap();
    assert!(
        !items1.iter().any(|i| i.key == "item/n"),
        "hop1 must not reach the bridge item"
    );

    let (items2, _) = graph_lane_items_with(
        "xray yankee",
        &e,
        &r,
        ReaderConfig::default(),
        LaneConfig {
            hops: 2,
            ..LaneConfig::default()
        },
    )
    .unwrap();
    let n = items2
        .iter()
        .find(|i| i.key == "item/n")
        .expect("hop2 must reach the bridge item");
    assert_eq!(n.hop, 2);
    assert_eq!(n.seed_count, 2, "reachable from both X and Y");
    assert!(
        n.path == vec!["Xray".to_string(), "Nexus".to_string()]
            || n.path == vec!["Yankee".to_string(), "Nexus".to_string()],
        "path must be the lexicographically smallest of the two shortest paths, got {:?}",
        n.path
    );
}

#[test]
fn multihop_hop2_does_not_reach_an_unconnected_item() {
    let (e, r) = bridge_graph();
    for hops in 1..=3u8 {
        let (items, _) = graph_lane_items_with(
            "xray yankee",
            &e,
            &r,
            ReaderConfig::default(),
            LaneConfig {
                hops,
                ..LaneConfig::default()
            },
        )
        .unwrap();
        assert!(
            !items.iter().any(|i| i.key == "item/z"),
            "item/z is unconnected to X/N/Y and must never appear (hops={hops})"
        );
    }
}

#[test]
fn multihop_hops_out_of_range_is_rejected() {
    let (e, r) = graph();
    for bad in [0u8, 4u8] {
        let err = graph_lane_items_with(
            "pi",
            &e,
            &r,
            ReaderConfig::default(),
            LaneConfig {
                hops: bad,
                ..LaneConfig::default()
            },
        )
        .unwrap_err();
        assert_eq!(err, LaneConfigError::HopsOutOfRange);
    }
}

/// R2 is the acceptance test: `graph_lane_items_with(hops=1)` must match
/// an independent one-hop implementation exactly, on a graph where hop 2
/// would add something if the hop boundary were off by one.
#[test]
fn multihop_hops1_is_identical_to_the_one_hop_lane() {
    let (e, r) = bridge_graph();
    for query in ["xray yankee", "xray", "yankee", "nexus"] {
        let (via_with, _) = graph_lane_items_with(
            query,
            &e,
            &r,
            ReaderConfig::default(),
            LaneConfig {
                hops: 1,
                ..LaneConfig::default()
            },
        )
        .unwrap();
        let reference = one_hop_reference(query, &e, &r, ReaderConfig::default());

        let via_with_keys: Vec<&str> = via_with.iter().map(|i| i.key.as_str()).collect();
        let reference_keys: Vec<&str> = reference.iter().map(|(k, ..)| k.as_str()).collect();
        assert_eq!(via_with_keys, reference_keys, "query={query:?}");

        for (got, (_, want_matched, want_count)) in via_with.iter().zip(reference.iter()) {
            assert_eq!(&got.matched_entities, want_matched, "query={query:?}");
            assert_eq!(&got.entity_count, want_count, "query={query:?}");
            assert_eq!(got.hop, 1, "query={query:?}");
        }
    }
}

#[test]
fn multihop_empty_seed_set_returns_nothing_at_every_hop() {
    let (e, r) = bridge_graph();
    for hops in 1..=3u8 {
        let (items, stats) = graph_lane_items_with(
            "zzzznotinthegraph",
            &e,
            &r,
            ReaderConfig::default(),
            LaneConfig {
                hops,
                ..LaneConfig::default()
            },
        )
        .unwrap();
        assert!(items.is_empty(), "hops={hops}");
        assert_eq!(stats.seeds, 0, "hops={hops}");
        assert_eq!(stats.fanout_capped, 0, "hops={hops}");
        assert_eq!(stats.frontier_capped, 0, "hops={hops}");
        assert_eq!(stats.hub_items_skipped, 0, "hops={hops}");
        assert_eq!(stats.candidates_capped, 0, "hops={hops}");
        assert_eq!(stats.candidates_total, 0, "hops={hops}");
        assert!(
            stats.entities_per_hop.iter().all(|&n| n == 0),
            "hops={hops} entities_per_hop={:?}",
            stats.entities_per_hop
        );
    }
}

#[test]
fn multihop_label_is_minimum_hop() {
    // item/a is held by seed X AND by X's neighbour N (a second mention
    // of the same item), so at hops=2 item/a must still label as hop 1,
    // matched only by X.
    let mut b = GraphBuilder::new();
    b.add_item(
        "item/a",
        &[
            ("Xray".into(), "CONCEPT".into(), "x concept".into()),
            ("Nexus".into(), "CONCEPT".into(), "n concept".into()),
        ],
        &[("Xray".into(), "Nexus".into(), "x relates to n".into(), 0.8)],
    );
    let (e, r, _) = b.finish();
    let (items, _) = graph_lane_items_with(
        "xray",
        &e,
        &r,
        ReaderConfig::default(),
        LaneConfig {
            hops: 2,
            ..LaneConfig::default()
        },
    )
    .unwrap();
    let a = items.iter().find(|i| i.key == "item/a").unwrap();
    assert_eq!(a.hop, 1);
    assert_eq!(a.matched_entities, vec!["Xray".to_string()]);
}

#[test]
fn multihop_bridge_outranks_single_seed_hop2_item() {
    // Two seeds X, Y, both connected to bridge N (item/n, seed_count=2).
    // X is also connected to a private neighbour P (item/p,
    // seed_count=1). Both are hop-2 items; the bridge must rank first.
    let mut b = GraphBuilder::new();
    b.add_item(
        "item/x",
        &[("Xray".into(), "CONCEPT".into(), "xray".into())],
        &[],
    );
    b.add_item(
        "item/y",
        &[("Yankee".into(), "CONCEPT".into(), "yankee".into())],
        &[],
    );
    b.add_item(
        "item/n",
        &[("Nexus".into(), "CONCEPT".into(), "bridge".into())],
        &[
            ("Xray".into(), "Nexus".into(), "x to n".into(), 0.8),
            ("Nexus".into(), "Yankee".into(), "n to y".into(), 0.8),
        ],
    );
    b.add_item(
        "item/p",
        &[("Papa".into(), "CONCEPT".into(), "private neighbour".into())],
        &[("Xray".into(), "Papa".into(), "x to p".into(), 0.8)],
    );
    let (e, r, _) = b.finish();
    let (items, _) = graph_lane_items_with(
        "xray yankee",
        &e,
        &r,
        ReaderConfig::default(),
        LaneConfig {
            hops: 2,
            ..LaneConfig::default()
        },
    )
    .unwrap();
    let n_pos = items.iter().position(|i| i.key == "item/n").unwrap();
    let p_pos = items.iter().position(|i| i.key == "item/p").unwrap();
    assert!(
        n_pos < p_pos,
        "the 2-seed bridge item must outrank the 1-seed item: {items:#?}"
    );
}

#[test]
fn multihop_fanout_cap_drops_and_counts() {
    let mut b = GraphBuilder::new();
    b.add_item(
        "item/s",
        &[("Sierra".into(), "CONCEPT".into(), "sierra".into())],
        &[],
    );
    let mut relations: Vec<(String, String, String, f64)> = Vec::new();
    for i in 0..20 {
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
            per_entity_fanout: 8,
            ..LaneConfig::default()
        },
    )
    .unwrap();
    assert_eq!(stats.fanout_capped, 12, "20 neighbours - 8 followed = 12");
    // Every hop-2 item comes from exactly one followed neighbour here.
    let hop2_count = items.iter().filter(|i| i.hop == 2).count();
    assert_eq!(hop2_count, 8, "exactly 8 neighbours followed");
}
