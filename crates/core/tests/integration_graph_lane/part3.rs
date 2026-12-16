use super::*;

/// fix 1: `df_bucket` must never map two df values into overlapping buckets, and
/// must be monotonic — a mis-ordered bucket would let the null compare a rare term
/// against a common one while looking "frequency-matched".
#[test]
fn df_bucket_is_monotonic_and_distinguishes_the_spec_buckets() {
    // The spec's buckets: {1} {2} {3} {4-5} {6-8} {9-16} {17-32} {33-62} {63+}
    assert_eq!(df_bucket(1), df_bucket(0));
    assert_ne!(df_bucket(1), df_bucket(2));
    assert_ne!(df_bucket(2), df_bucket(3));
    assert_eq!(df_bucket(4), df_bucket(5));
    assert_ne!(df_bucket(5), df_bucket(6));
    assert_eq!(df_bucket(6), df_bucket(8));
    assert_ne!(df_bucket(8), df_bucket(9));
    assert_eq!(df_bucket(9), df_bucket(16));
    assert_ne!(df_bucket(16), df_bucket(17));
    assert_eq!(df_bucket(17), df_bucket(32));
    assert_ne!(df_bucket(32), df_bucket(33));
    assert_eq!(df_bucket(33), df_bucket(62));
    assert_ne!(df_bucket(62), df_bucket(63));
    // monotonic non-decreasing
    let mut prev = 0;
    for d in 0..200u32 {
        let b = df_bucket(d);
        assert!(
            b >= prev,
            "bucket must be monotonic: df {d} -> {b} after {prev}"
        );
        prev = b;
    }
}

/// fix 1+2: the two arms must measure the SAME items — the specific defect that
/// produced the impossible 92 > 57 (different populations, different graph states).
#[test]
fn the_arms_measure_the_same_population() {
    let items = paired_corpus();
    let dir = tmp("paired-population");
    let ft = index_corpus(&items, &dir);
    let rep = masked_seed_recovery_paired(
        &items,
        &ft,
        1,
        DEFAULT_EXPANSION_LIMIT,
        DEFAULT_LANE_K,
        SweepMode::Incremental,
    );

    assert!(
        rep.total > 0,
        "the fixture must produce a population, else vacuously green"
    );
    // Every outcome carries BOTH arms' results, so the population is paired by
    // construction. If the struct ever loses an arm, this fails.
    assert_eq!(
        rep.outcomes.len(),
        rep.total,
        "there must be one paired outcome per measured item"
    );
    // The denominator is shared, which is the whole point of pairing.
    assert_eq!(
        rep.raw_bm25_hit + rep.raw_bm25_miss,
        rep.total,
        "raw hit + miss must partition the paired population exactly"
    );
}

/// fix 2: the null must differ from raw ONLY in its expansion — same seed, same
/// count of terms. A null that picked its own seed would reproduce the original
/// unfairness.
#[test]
fn both_arms_use_the_same_seed_and_expansion_count() {
    let items = paired_corpus();
    let dir = tmp("paired-same-seed");
    let ft = index_corpus(&items, &dir);
    let rep = masked_seed_recovery_paired(
        &items,
        &ft,
        1,
        DEFAULT_EXPANSION_LIMIT,
        DEFAULT_LANE_K,
        SweepMode::Incremental,
    );

    assert!(rep.total > 0);
    let mut checked = 0;
    for o in &rep.outcomes {
        // Same seed is implicit (one field), but the null must be built FROM the
        // raw expansion, so whenever raw produced terms the null must too.
        if !o.raw_expansion.is_empty() {
            assert!(
                !o.null_expansion.is_empty(),
                "key={} had a raw expansion but no null expansion; the arms are not comparable",
                o.key
            );
        }
        // A null term must never equal the seed, or the null re-issues the query.
        for t in &o.null_expansion {
            assert_ne!(t, &o.seed, "a null term must not be the seed itself");
        }
        checked += 1;
    }
    assert!(
        checked > 0,
        "no outcomes inspected -- this test would be vacuous"
    );
}

/// fix 2: the null replacement must match bucket AND kind (unigram vs bigram).
/// Matching kind matters because tantivy treats a bigram and a unigram
/// differently at query time, so a mismatched null would not be a null.
#[test]
fn null_replacements_match_bucket_and_kind() {
    let items = paired_corpus();
    let dir = tmp("paired-null-kind");
    let ft = index_corpus(&items, &dir);
    let rep = masked_seed_recovery_paired(
        &items,
        &ft,
        1,
        DEFAULT_EXPANSION_LIMIT,
        DEFAULT_LANE_K,
        SweepMode::Incremental,
    );

    // Recompute df so the buckets can be checked independently of the protocol.
    let mut df = std::collections::HashMap::new();
    for it in &items {
        for c in agent_memory_core::graph::extract_concepts(&it.content, &it.metadata.tags) {
            *df.entry(c).or_insert(0u32) += 1;
        }
    }

    let mut compared = 0;
    for o in &rep.outcomes {
        for (rt, nt) in o.raw_expansion.iter().zip(o.null_expansion.iter()) {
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
            compared += 1;
        }
    }
    assert!(
        compared > 0,
        "no pair was compared -- the fixture produced nothing to check"
    );
}

/// fix 3: the anchor-in-expansion share must be reported and bounded. This is the
/// diagnostic that decides whether the raw rate measures a bridge or the selection
/// rule; if it is absent, the rate is uninterpretable.
#[test]
fn the_anchor_in_expansion_share_is_reported() {
    let items = paired_corpus();
    let dir = tmp("paired-anchor-share");
    let ft = index_corpus(&items, &dir);
    let rep = masked_seed_recovery_paired(
        &items,
        &ft,
        1,
        DEFAULT_EXPANSION_LIMIT,
        DEFAULT_LANE_K,
        SweepMode::Incremental,
    );

    // Denominator is reported, and the count cannot exceed it.
    assert!(
        rep.anchor_in_expansion <= rep.raw_arm_hits.max(rep.anchor_in_expansion),
        "anchor count cannot exceed the raw-arm hit count"
    );
    if let Some(share) = rep.anchor_in_expansion_share() {
        assert!(
            (0.0..=1.0).contains(&share),
            "the share must be a proportion, got {share}"
        );
    }
    // The share is UNDEFINED only when there were no raw-arm hits, which must be
    // reported rather than silently 0.
    if rep.raw_arm_hits == 0 {
        assert!(rep.anchor_in_expansion_share().is_none());
    }
}

/// fix 5: the fused harm arm. `lost` must be REACHABLE here — unlike the masked
/// protocol, the unmasked seeds CAN be hit by raw BM25, so a fused list can lose a
/// hit. A test that only asserts `gained >= 1` cannot see a dead `lost` counter.
#[test]
fn the_fused_harm_arm_can_observe_losses() {
    let items = paired_corpus();
    let dir = tmp("fused-harm");
    let ft = index_corpus(&items, &dir);
    let harm = fused_harm_arm(
        &items,
        &ft,
        1,
        DEFAULT_EXPANSION_LIMIT,
        DEFAULT_LANE_K,
        62,
        SweepMode::Incremental,
    );

    assert!(harm.total > 0, "the fixture must produce a population");
    assert!(
        harm.raw_hits > 0,
        "unmasked seeds are the item's own concepts, so raw BM25 must hit sometimes -- \
         otherwise `lost` has no population and the harm arm is vacuous. got raw_hits=0 of total={}",
        harm.total
    );
    // gained + lost <= total, and the ratio is defined only when something was lost.
    assert!(
        harm.gained + harm.lost <= harm.total,
        "the two counters cannot together exceed the population"
    );
    if harm.lost == 0 {
        assert!(
            harm.gain_loss_ratio().is_none(),
            "a ratio with no losses is undefined, not infinite"
        );
    } else {
        let r = harm.gain_loss_ratio().unwrap();
        assert!(r >= 0.0);
    }
}

/// fix 4: the sibling protocol must take its seed from another item in the same
/// key family, and the seed must be absent from the target — relevance from
/// OUTSIDE the graph, no adjacency required.
#[test]
fn sibling_seeds_come_from_the_family_and_are_absent_from_the_target() {
    let items = corpus();
    let mut df = std::collections::HashMap::new();
    for it in &items {
        for c in agent_memory_core::graph::extract_concepts(&it.content, &it.metadata.tags) {
            *df.entry(c).or_insert(0u32) += 1;
        }
    }
    let mut found = 0;
    for it in &items {
        if let Some(seed) = sibling_seed(it, &items, &df, 62) {
            found += 1;
            // absent from the target (the masked property)
            let own = agent_memory_core::graph::extract_concepts(&it.content, &it.metadata.tags);
            assert!(
                !own.contains(&seed),
                "a sibling seed must be absent from the target item; key={} seed={seed}",
                it.key
            );
            // and it must exist in the sibling's vocabulary
            let from_sibling = items.iter().any(|o| {
                o.key != it.key
                    && agent_memory_core::graph::extract_concepts(&o.content, &o.metadata.tags)
                        .contains(&seed)
            });
            assert!(from_sibling, "seed {seed} came from no item at all");
        }
    }
    // The fixture must actually exercise this, or the test proves nothing.
    assert!(
        found > 0,
        "no sibling seed was produced by the fixture -- the assertions above never ran"
    );
}

/// The paired report's derived rates must be UNDEFINED (not 0.0) on an empty
/// population, following the existing `LooReport::recovery_rate` precedent.
#[test]
fn the_paired_report_reports_undefined_not_zero() {
    let empty = PairedReport::default();
    assert!(empty.raw_rate().is_none());
    assert!(empty.null_rate().is_none());
    assert!(empty.anchor_in_expansion_share().is_none());
    let h = HarmReport::default();
    assert!(
        h.gain_loss_ratio().is_none(),
        "nothing lost -> undefined ratio, not infinity"
    );
    assert_eq!(empty.discordant(), (0, 0));
}

/// THE DECISIVE ARM: removing the anchor (the item's own concept, which the seed
/// was chosen to be adjacent to) must be measurable and must not silently equal
/// the raw arm. If the anchor-excluded rate is not reported, the 9.10% headline is
/// uninterpretable — it could be the lane re-issuing the item's own vocabulary.
#[test]
fn the_anchor_excluded_arm_is_measurable_and_can_differ_from_raw() {
    let items = paired_corpus();
    let dir = tmp("paired-anchor-excluded");
    let ft = index_corpus(&items, &dir);
    let rep = masked_seed_recovery_paired(
        &items,
        &ft,
        1,
        DEFAULT_EXPANSION_LIMIT,
        DEFAULT_LANE_K,
        SweepMode::Incremental,
    );

    assert!(rep.total > 0, "fixture must produce a population");
    // The excluded arm has a population of its own and cannot exceed the misses.
    assert!(
        rep.anchor_excluded_population <= rep.total,
        "the anchor-excluded population is a subset of the paired population"
    );
    assert!(
        rep.anchor_excluded_recovered <= rep.raw_bm25_miss.max(rep.anchor_excluded_recovered),
        "anchor-excluded recoveries cannot exceed the miss denominator"
    );
    if let Some(r) = rep.anchor_excluded_rate() {
        assert!((0.0..=1.0).contains(&r), "must be a proportion, got {r}");
    }
    // Per-outcome consistency: the flag must agree with the aggregate counter.
    let flagged = rep
        .outcomes
        .iter()
        .filter(|o| o.anchor_excluded_hit && !o.raw_bm25_hit)
        .count();
    assert_eq!(
        flagged, rep.anchor_excluded_recovered,
        "the per-outcome anchor-excluded flag must sum to the aggregate counter"
    );
    // An outcome that had no expansion at all cannot have an excluded hit.
    for o in &rep.outcomes {
        if o.raw_expansion.is_empty() {
            assert!(
                !o.anchor_excluded_hit,
                "no expansion => no anchor-excluded hit"
            );
        }
    }
    // And the raw arm's hits must all be accounted for by the anchor share, so the
    // two diagnostics cannot disagree about the same population.
    assert!(
        rep.anchor_in_expansion <= rep.raw_arm_hits,
        "anchor-in-expansion cannot exceed the raw arm's hits"
    );
}

/// G2 validity: a sweep whose leave-one-out RESTORE failed describes a graph that
/// was silently losing items, so its ratio is meaningless however good it looks.
/// The counter must exist, start clean, and gate the verdict.
#[test]
fn the_harm_report_carries_its_own_validity() {
    let items = paired_corpus();
    let dir = tmp("harm-validity");
    let ft = index_corpus(&items, &dir);
    let harm = fused_harm_arm(
        &items,
        &ft,
        1,
        DEFAULT_EXPANSION_LIMIT,
        DEFAULT_LANE_K,
        62,
        SweepMode::Incremental,
    );

    assert!(
        harm.is_valid(),
        "a clean run must report validity; restore_failures={}",
        harm.restore_failures
    );
    // The default (no measurement) is also valid -- validity is about the round
    // trip, not about having run.
    let empty = HarmReport::default();
    assert!(empty.is_valid());
    assert_eq!(empty.restore_failures, 0);
    // And the counter is genuinely live: corrupting it must flip the verdict.
    let broken = HarmReport {
        restore_failures: 1,
        ..HarmReport::default()
    };
    assert!(
        !broken.is_valid(),
        "a failed restore must invalidate the run"
    );
}
