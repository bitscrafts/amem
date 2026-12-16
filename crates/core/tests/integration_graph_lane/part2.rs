use super::*;

// ===========================================================================
// spec-09 R3 — the harness reports its own blindness
// ===========================================================================

#[test]
fn the_report_counts_df1_seeds() {
    // Every item's own concepts are unique to that item (never shared with
    // another item), so under `SeedMode::ContentConcepts`'s rarest-first
    // ranking every chosen seed must have content df == 1.
    let items = vec![
        item(
            "t/one",
            "raretermalpha raretermalphatwo common filler words",
            &[],
        ),
        item(
            "t/two",
            "raretermbeta raretermbetatwo common filler words",
            &[],
        ),
        item(
            "t/three",
            "raretermgamma raretermgammatwo common filler words",
            &[],
        ),
    ];
    let dir = tmp("df1-seeds");
    let ft = index_corpus(&items, &dir);

    let rep = leave_one_out_recovery_seeded(
        &items,
        &ft,
        DEFAULT_SEED_TERMS,
        1,
        DEFAULT_EXPANSION_LIMIT,
        DEFAULT_LANE_K,
        SeedMode::ContentConcepts,
    );

    assert!(
        rep.seeds_chosen > 0,
        "precondition: at least one seed must have been chosen"
    );
    assert_eq!(
        rep.seeds_with_df1, rep.seeds_chosen,
        "every item's rarest concepts are singletons (unique per item), so \
         every chosen seed must have df == 1; seeds_with_df1={} seeds_chosen={}",
        rep.seeds_with_df1, rep.seeds_chosen
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_report_counts_empty_expansion() {
    // CONTROL for `the_report_counts_df1_seeds`: five IDENTICAL items, so
    // every concept has content df == 5 (>= 2) and survives its own
    // leave-one-out subtraction (four other items still carry its edges).
    // `items_with_empty_expansion` must be 0 — a plausible-but-wrong
    // implementation increments it for ANY empty expansion, including one
    // this corpus should never produce.
    let items: Vec<MemoryItem> = (0..5)
        .map(|i| item(&format!("t/dup{i}"), "wordalpha wordbeta", &[]))
        .collect();
    let dir = tmp("empty-expansion-control");
    let ft = index_corpus(&items, &dir);

    let rep = leave_one_out_recovery_seeded(
        &items,
        &ft,
        DEFAULT_SEED_TERMS,
        1,
        DEFAULT_EXPANSION_LIMIT,
        DEFAULT_LANE_K,
        SeedMode::ContentConcepts,
    );

    assert!(rep.total > 0, "precondition: items must have been measured");
    assert_eq!(
        rep.items_with_empty_expansion, 0,
        "seeds have df >= 2 here (5 identical items), so removing ONE must \
         not empty any item's expansion; got {}",
        rep.items_with_empty_expansion
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ===========================================================================
// spec-09 R4 — a protocol that can see the lane (masked_seed_recovery)
// ===========================================================================

#[test]
fn masked_seed_is_absent_from_the_item() {
    let items = corpus();
    let dir = tmp("masked-absent");
    let ft = index_corpus(&items, &dir);

    let rep = masked_seed_recovery(
        &items,
        &ft,
        1,
        DEFAULT_EXPANSION_LIMIT,
        DEFAULT_LANE_K,
        Arm::Raw,
    );
    assert!(
        !rep.results.is_empty(),
        "precondition: at least one item must have an eligible masked seed"
    );

    for r in &rep.results {
        let it = items.iter().find(|i| i.key == r.key).expect("known item");
        let seed = &r.seed_terms[0];
        for part in seed.split('_') {
            assert!(
                !it.key.to_lowercase().contains(part),
                "masked seed {seed:?} (part {part:?}) must be absent from key {:?}",
                it.key
            );
            for tag in &it.metadata.tags {
                assert!(
                    !tag.to_lowercase().contains(part),
                    "masked seed {seed:?} (part {part:?}) must be absent from tag {tag:?}"
                );
            }
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn masked_lane_query_excludes_the_seed() {
    let items = corpus();
    let dir = tmp("masked-excludes-seed");
    let ft = index_corpus(&items, &dir);

    let rep = masked_seed_recovery(
        &items,
        &ft,
        1,
        DEFAULT_EXPANSION_LIMIT,
        DEFAULT_LANE_K,
        Arm::Raw,
    );
    let with_expansion: Vec<_> = rep
        .results
        .iter()
        .filter(|r| !r.expansion_terms.is_empty())
        .collect();
    assert!(
        !with_expansion.is_empty(),
        "precondition: at least one item must have a non-empty expansion"
    );

    for r in with_expansion {
        let seed = &r.seed_terms[0];
        assert!(
            !r.expansion_terms.contains(seed),
            "lane query for {} must not contain its own seed {seed:?}: {:?}",
            r.key,
            r.expansion_terms
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn masked_protocol_reports_a_population() {
    let items = corpus();
    let dir = tmp("masked-population");
    let ft = index_corpus(&items, &dir);

    let rep = masked_seed_recovery(
        &items,
        &ft,
        1,
        DEFAULT_EXPANSION_LIMIT,
        DEFAULT_LANE_K,
        Arm::Raw,
    );
    assert!(
        rep.total > 0,
        "a protocol that matched nothing must not report a clean zero; \
         got total=0, skipped={}",
        rep.skipped
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ===========================================================================
// spec-09 R5 — arms: Raw vs a frequency-matched, deterministic Null
// ===========================================================================

#[test]
fn the_null_arm_draws_from_the_same_df_bucket() {
    let items = corpus();
    let dir = tmp("null-bucket");
    let ft = index_corpus(&items, &dir);

    let raw = masked_seed_recovery(
        &items,
        &ft,
        1,
        DEFAULT_EXPANSION_LIMIT,
        DEFAULT_LANE_K,
        Arm::Raw,
    );
    let null = masked_seed_recovery(
        &items,
        &ft,
        1,
        DEFAULT_EXPANSION_LIMIT,
        DEFAULT_LANE_K,
        Arm::Null,
    );
    let df = content_df_map(&items);

    let mut compared = 0usize;
    for null_r in &null.results {
        if let Some(raw_r) = raw.results.iter().find(|r| r.key == null_r.key) {
            let raw_df = df.get(&raw_r.seed_terms[0]).copied().unwrap_or(0);
            let null_df = df.get(&null_r.seed_terms[0]).copied().unwrap_or(0);
            assert_eq!(
                raw_df, null_df,
                "item {}: null term {:?} (df={null_df}) must be in the same df \
                 bucket as the raw term {:?} (df={raw_df}) it replaces",
                null_r.key, null_r.seed_terms[0], raw_r.seed_terms[0]
            );
            compared += 1;
        }
    }
    assert!(
        compared > 0,
        "precondition: at least one item must appear in both arms' results"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_null_arm_is_deterministic() {
    let items = corpus();
    let dir = tmp("null-determinism");
    let ft = index_corpus(&items, &dir);

    let a = masked_seed_recovery(
        &items,
        &ft,
        1,
        DEFAULT_EXPANSION_LIMIT,
        DEFAULT_LANE_K,
        Arm::Null,
    );
    let b = masked_seed_recovery(
        &items,
        &ft,
        1,
        DEFAULT_EXPANSION_LIMIT,
        DEFAULT_LANE_K,
        Arm::Null,
    );

    assert!(
        !a.results.is_empty(),
        "precondition: the null arm must have selected at least one item"
    );
    let a_seeds: Vec<(&String, &String)> = a
        .results
        .iter()
        .map(|r| (&r.key, &r.seed_terms[0]))
        .collect();
    let b_seeds: Vec<(&String, &String)> = b
        .results
        .iter()
        .map(|r| (&r.key, &r.seed_terms[0]))
        .collect();
    assert_eq!(
        a_seeds, b_seeds,
        "the null arm must choose IDENTICAL terms across two runs of the same corpus \
         (no RNG without a fixed seed)"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ===========================================================================
// spec-09 R6 — the harm arm: what the lane query costs, not just what it gains
// ===========================================================================

#[test]
fn the_harm_arm_counts_gained_and_lost() {
    let items = corpus();
    let dir = tmp("harm-arm");
    let ft = index_corpus(&items, &dir);

    let rep = masked_seed_recovery(
        &items,
        &ft,
        1,
        DEFAULT_EXPANSION_LIMIT,
        DEFAULT_LANE_K,
        Arm::Raw,
    );

    assert!(
        rep.gained >= 1,
        "expected at least one item where the lane recovered what raw missed \
         (masked seeds are absent from their item, so raw should miss almost \
         everywhere); got gained={}, total={}",
        rep.gained,
        rep.total
    );
    // Reported as INDEPENDENT counters, not folded into one number.
    assert_eq!(
        rep.gained, rep.recovered,
        "gained must restate recovered at the arm level"
    );
    assert!(
        rep.gained + rep.lost <= rep.total,
        "sanity: the two harm counters cannot together exceed the measured population"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// spec-09 R6: the harm arm is only OBSERVABLE in the protocol whose query is the
/// item's own vocabulary.
///
/// `masked_seed_recovery` deliberately picks a seed ABSENT from the item
/// (`masked_eligible`), so `raw_hit` is structurally always false there and
/// `rep.lost` can never increment. A counter that cannot fire is not evidence,
/// so this test *measures* the vacuity rather than leaving it implied — if a
/// future change makes the masked arm able to hit raw BM25, this fails and the
/// `lost` semantics must be reconsidered.
#[test]
fn the_masked_arm_cannot_observe_the_harm_it_reports_zero() {
    let items = corpus();
    let dir = tmp("masked-lost-vacuity");
    let ft = index_corpus(&items, &dir);

    let masked = masked_seed_recovery(
        &items,
        &ft,
        1,
        DEFAULT_EXPANSION_LIMIT,
        DEFAULT_LANE_K,
        Arm::Raw,
    );
    assert!(
        masked.total > 0,
        "the fixture must produce a measured population, else this test is vacuous"
    );
    assert_eq!(
        masked.raw_bm25_hit, 0,
        "a masked seed is by construction absent from its item, so raw BM25 must \
         never hit it -- got raw_bm25_hit={}",
        masked.raw_bm25_hit
    );
    assert_eq!(
        masked.lost, 0,
        "lost is structurally unreachable in the masked arm; if it fired, \
         masked_eligible is no longer guaranteeing absence"
    );

    // CONTROL: the UNMASKED protocol CAN hit raw BM25 (its query is the item's
    // own concepts), so `lost` is measurable there. This is what proves the
    // counter is not dead code -- it is scoped to the right protocol.
    let unmasked = leave_one_out_recovery_seeded(
        &items,
        &ft,
        DEFAULT_SEED_TERMS,
        1,
        DEFAULT_EXPANSION_LIMIT,
        DEFAULT_LANE_K,
        SeedMode::ContentConcepts,
    );
    assert!(
        unmasked.raw_bm25_hit > 0,
        "the unmasked protocol queries an item with its own concepts, so raw BM25 \
         must hit sometimes -- otherwise the harm arm has no population in EITHER \
         protocol and `lost` would be dead code. got raw_bm25_hit={} of total={}",
        unmasked.raw_bm25_hit,
        unmasked.total
    );

    let _ = std::fs::remove_dir_all(&dir);
}
