use super::*;

#[test]
fn relmatch_strength_is_not_used() {
    let build = |s_y: f64, s_z: f64| {
        let mut b = GraphBuilder::new();
        b.add_item(
            "item/e",
            &[
                ("X".into(), "CONCEPT".into(), "x".into()),
                ("Y".into(), "CONCEPT".into(), "y".into()),
                ("Z".into(), "CONCEPT".into(), "z".into()),
            ],
            &[],
        );
        b.add_item(
            "item/p",
            &[],
            &[(
                "X".into(),
                "Y".into(),
                "deploy rollback broke cron".into(),
                s_y,
            )],
        );
        b.add_item(
            "item/q",
            &[],
            &[(
                "X".into(),
                "Z".into(),
                "deploy rollback broke cron".into(),
                s_z,
            )],
        );
        b.finish()
    };
    let (e1, r1, _) = build(0.9, 0.1);
    let (e2, r2, _) = build(0.1, 0.9);
    let cfg = LaneConfig {
        max_relations: 1,
        ..rel_lane(true)
    };
    let a = graph_lane_run("deploy rollback", &e1, &r1, ReaderConfig::default(), cfg).unwrap();
    let b = graph_lane_run("deploy rollback", &e2, &r2, ReaderConfig::default(), cfg).unwrap();
    assert_eq!(a.0, b.0, "swapping strengths must not change the items");
    assert_eq!(a.1, b.1, "...or the stats");
    assert_eq!(a.2, b.2, "...or the matched relations");
    assert_eq!(a.2.len(), 1);
    assert_eq!(a.1.relations.relations_capped, 1);
}

#[test]
fn relmatch_deterministic_under_input_permutation() {
    let (e, r) = relation_rich_graph();
    let mut e_rev = e.clone();
    e_rev.reverse();
    let mut r_rev = r.clone();
    r_rev.reverse();
    for query in ["pi ollama", "rollback cron", "pi calls ollama provider"] {
        let a = graph_lane_run(query, &e, &r, ReaderConfig::default(), rel_lane(true)).unwrap();
        let b = graph_lane_run(
            query,
            &e_rev,
            &r_rev,
            ReaderConfig::default(),
            rel_lane(true),
        )
        .unwrap();
        assert_eq!(a, b, "query={query:?}");
    }
}
