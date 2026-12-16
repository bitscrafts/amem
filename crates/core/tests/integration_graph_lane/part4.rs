use super::*;

/// R1 + N3: a real fixture must produce a population, and a fixture with NO
/// 3-member family must produce `total == 0` with UNDEFINED rates -- never 0.0%.
#[test]
fn family_recall_reports_a_population_or_fails() {
    let items = family_corpus();
    let dir = tmp("family-population");
    let ft = index_corpus(&items, &dir);
    let rep = family_recall(&items, &ft, 20, 1, 10, 62, SweepMode::Incremental);

    assert!(
        rep.total > 0,
        "the fixture has 3-member families, so it must produce a population; \
         total={} skipped={} families={}",
        rep.total,
        rep.skipped,
        rep.families
    );
    assert!(rep.families > 0, "at least one family must contribute");

    // And a corpus with no 3-member family at all yields an EMPTY, UNDEFINED run.
    let solo = vec![
        item("s/only-one", "alpha beta gamma", &["type:note"]),
        item("other/one", "delta epsilon zeta", &["type:note"]),
    ];
    let dir2 = tmp("family-population-none");
    let ft2 = index_corpus(&solo, &dir2);
    let none = family_recall(&solo, &ft2, 20, 1, 10, 62, SweepMode::Incremental);
    assert_eq!(none.total, 0, "no 3-member family => no population");
    assert!(none.raw_rate().is_none(), "UNDEFINED, not 0.0");
    assert!(none.lane_rate().is_none(), "UNDEFINED, not 0.0");
    assert!(none.null_rate().is_none(), "UNDEFINED, not 0.0");
    assert!(none.margin_over_null().is_none(), "UNDEFINED, not 0.0");
    assert!(none.passes_gate().is_none(), "UNDEFINED, not a FAIL");
}

/// N1: two runs on the same corpus produce identical counts.
#[test]
fn family_recall_is_deterministic() {
    let items = family_corpus();
    let dir = tmp("family-determinism");
    let ft = index_corpus(&items, &dir);
    let a = family_recall(&items, &ft, 20, 1, 10, 62, SweepMode::Incremental);
    let b = family_recall(&items, &ft, 20, 1, 10, 62, SweepMode::Incremental);
    assert_eq!(a.total, b.total, "population must be reproducible");
    assert_eq!(a.skipped, b.skipped);
    assert_eq!(a.families, b.families);
    assert_eq!(a.raw_recall_at_k, b.raw_recall_at_k);
    assert_eq!(a.lane_recall_at_k, b.lane_recall_at_k);
    assert_eq!(a.null_recall_at_k, b.null_recall_at_k);
    assert_eq!(a.restore_failures, b.restore_failures);
    assert!(a.is_valid() && b.is_valid());
}

/// R1: `workspace/activity` families are excluded even when they have >= 3 members
/// -- their "families" are dates, not topics.
#[test]
fn family_recall_skips_activity_families() {
    // ONLY an activity family with 3 members, so any measured item would be one.
    let mut items = Vec::new();
    for i in 0..3 {
        items.push(item(
            &format!("workspace/activity/2026092{i}/row{i}"),
            &format!("task ended completed model{} platform", i),
            &["type:activity"],
        ));
    }
    let dir = tmp("family-activity-only");
    let ft = index_corpus(&items, &dir);
    let rep = family_recall(&items, &ft, 20, 1, 10, 62, SweepMode::Incremental);

    assert_eq!(rep.total, 0, "activity families must not be measured");
    assert_eq!(
        rep.families, 0,
        "and must not be counted as contributing families"
    );
    assert_eq!(
        rep.skipped,
        items.len(),
        "each item is skipped, and reported"
    );
}

/// R2: the lane and null queries must have EQUAL term counts and match on df bucket
/// AND kind. The lists themselves are carried on the per-item outcomes, so the
/// comparison is direct: equal term counts, every pair matching df bucket AND kind.
/// Unequal lists are not comparable, and a `zip` over them would misalign.
#[test]
fn family_lane_arm_differs_from_null_only_in_expansion() {
    let items = family_corpus();
    let dir = tmp("family-arm-parity");
    let ft = index_corpus(&items, &dir);
    let rep = family_recall(&items, &ft, 20, 1, 10, 62, SweepMode::Incremental);

    assert!(rep.total > 0, "fixture must produce a population");
    assert_eq!(
        rep.outcomes.len(),
        rep.total,
        "one outcome per measured item"
    );
    // Independent recomputation of the df map, mirroring
    // `content_document_frequencies`, so the buckets are checked from the corpus
    // and not from the protocol's own bookkeeping.
    let df = content_df_map(&items);

    let mut compared = 0;
    for o in &rep.outcomes {
        // The lane and null queries must carry the SAME term count.
        assert_eq!(
            o.expansion.len(),
            o.null_expansion.len(),
            "key {}: expansion ({:?}) and null ({:?}) differ in term count",
            o.key,
            o.expansion,
            o.null_expansion
        );
        for (rt, nt) in o.expansion.iter().zip(o.null_expansion.iter()) {
            let rb = df_bucket(df.get(rt).copied().unwrap_or(0));
            let nb = df_bucket(df.get(nt).copied().unwrap_or(0));
            assert_eq!(
                rb, nb,
                "null term {nt} (bucket {nb}) does not match raw term {rt} (bucket {rb})"
            );
            assert_eq!(
                is_bigram(rt),
                is_bigram(nt),
                "null term {nt} differs in KIND from raw term {rt} (unigram vs bigram)"
            );
            assert_ne!(
                rt, nt,
                "a null term identical to the raw term is no control"
            );
            compared += 1;
        }
    }
    assert!(
        compared > 0,
        "no lane/null pair was compared -- the fixture produced nothing to check"
    );
}

/// The three arms are measured on ONE population: raw + skipped accounts for the
/// corpus exactly, one outcome carries all three arm results, and the aggregate
/// counters agree with the per-outcome flags they summarize.
#[test]
fn family_recall_arms_share_one_population() {
    let items = family_corpus();
    let dir = tmp("family-one-population");
    let ft = index_corpus(&items, &dir);
    let rep = family_recall(&items, &ft, 20, 1, 10, 62, SweepMode::Incremental);

    assert!(rep.total > 0);
    // The accounting is exact: every item is either measured or skipped.
    assert_eq!(
        rep.total + rep.skipped,
        items.len(),
        "raw + skipped must account for the corpus exactly"
    );
    assert_eq!(
        rep.outcomes.len(),
        rep.total,
        "every measured item carries its three arm results"
    );
    // Every arm's aggregate is bounded by the shared denominator, and each one is
    // exactly the count its per-outcome flags produce (the arms cannot have been
    // computed over different item sets).
    for (name, agg, per_outcome) in [
        (
            "raw",
            rep.raw_recall_at_k,
            rep.outcomes.iter().filter(|o| o.raw_hit).count(),
        ),
        (
            "lane",
            rep.lane_recall_at_k,
            rep.outcomes.iter().filter(|o| o.lane_hit).count(),
        ),
        (
            "null",
            rep.null_recall_at_k,
            rep.outcomes.iter().filter(|o| o.null_hit).count(),
        ),
    ] {
        assert!(
            agg <= rep.total,
            "{name} recall ({agg}) cannot exceed total ({})",
            rep.total
        );
        assert_eq!(
            agg, per_outcome,
            "{name} aggregate must equal its per-outcome flags -- the arms are one population"
        );
    }
    // Rates are proportions, and the margin is a difference of proportions.
    for v in [rep.raw_rate(), rep.lane_rate(), rep.null_rate()]
        .into_iter()
        .flatten()
    {
        assert!((0.0..=1.0).contains(&v), "must be a proportion, got {v}");
    }
    if let (Some(m), Some(l), Some(n)) = (rep.margin_over_null(), rep.lane_rate(), rep.null_rate())
    {
        assert!(
            (m - 100.0 * (l - n)).abs() < 1e-9,
            "margin must be lane - null in points"
        );
    }
    assert_eq!(rep.k, 20, "the report must record the k it was taken at");
}

/// N3: an empty population reports UNDEFINED everywhere and no verdict -- it must
/// never look like a measured failure.
#[test]
fn family_recall_reports_undefined_not_zero() {
    let empty = agent_memory_core::graph_lane_paired::FamilyReport::default();
    assert!(empty.raw_rate().is_none());
    assert!(empty.lane_rate().is_none());
    assert!(empty.null_rate().is_none());
    assert!(empty.margin_over_null().is_none());
    assert!(
        empty.passes_gate().is_none(),
        "no population => no verdict, not PASS or FAIL"
    );
    // `is_valid` is about the round trip, so a never-run report is valid.
    assert!(empty.is_valid());
    // And the gate must be a real gate: a live counter flips it.
    let broken = agent_memory_core::graph_lane_paired::FamilyReport {
        total: 100,
        lane_recall_at_k: 30,
        null_recall_at_k: 5,
        restore_failures: 1,
        ..agent_memory_core::graph_lane_paired::FamilyReport::default()
    };
    assert!(
        !broken.passes_gate().unwrap_or(true),
        "a run with failed restores must not pass, however good the margin looks"
    );
}
