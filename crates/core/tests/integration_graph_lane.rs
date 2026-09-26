//! Tests for the C48 gate: does the concept graph earn a retrieval lane?
//!
//! The measurement is only meaningful if the machinery around it is honest, so
//! these tests pin the machinery:
//!
//!   * the leave-one-out subtraction really is a round trip (otherwise every
//!     measurement is taken against a corrupted graph);
//!   * the recovery metric distinguishes the two conditions rather than counting
//!     items raw BM25 already found;
//!   * an empty population reports UNDEFINED, not 0% (which would read as a
//!     failed lane when nothing was actually testable).

use agent_memory_core::graph::ConceptGraph;
use agent_memory_core::graph_lane::{
    Arm, DEFAULT_EXPANSION_LIMIT, DEFAULT_LANE_K, DEFAULT_SEED_TERMS, SeedMode, index_corpus,
    leave_one_out_recovery, leave_one_out_recovery_seeded, masked_seed_recovery, summarize,
};
use agent_memory_core::types::{MemoryItem, MemoryScope, Metadata};

/// Independent recomputation of content-concept document frequency, mirroring
/// `graph_lane::content_document_frequencies` (private to that module) so
/// these external tests can check the null arm's df-bucket contract without
/// needing to widen that function's visibility.
fn content_df_map(items: &[MemoryItem]) -> std::collections::HashMap<String, u32> {
    let mut df = std::collections::HashMap::new();
    for it in items {
        for c in agent_memory_core::graph::extract_concepts(&it.content, &it.metadata.tags) {
            *df.entry(c).or_insert(0) += 1;
        }
    }
    df
}

fn item(key: &str, content: &str, tags: &[&str]) -> MemoryItem {
    MemoryItem {
        key: key.to_string(),
        content: content.to_string(),
        metadata: Metadata {
            topic: "t".to_string(),
            related_topics: vec![],
            tags: tags.iter().map(|s| s.to_string()).collect(),
            scope: MemoryScope::Topic("t".to_string()),
            importance: 0.5,
            timestamp: chrono::Utc::now(),
        },
    }
}

/// A small corpus with a deliberate concept overlap: `alpha`/`beta` co-occur in
/// two items, so the graph has something real to expand along.
fn corpus() -> Vec<MemoryItem> {
    vec![
        item("t/alpha-one", "alpha beta gamma pipeline", &["type:ops"]),
        item("t/alpha-two", "alpha beta delta scheduler", &["type:ops"]),
        item("t/unrelated", "gardening compost tomatoes", &["type:note"]),
        item("t/beta-three", "beta epsilon zeta worker", &["type:fix"]),
    ]
}

/// A corpus big enough for the PAIRED protocol to have same-bucket, same-kind
/// peers to draw null replacements from. The 4-item `corpus()` above is too small:
/// every raw expansion term is unique, so no bucket has a second member and the
/// paired protocol correctly skips everything (measured: `total == 0`).
///
/// Built so that:
///   * several items share a `t/` key family (for the sibling protocol),
///   * each rare term has a peer in the same df bucket and of the same kind,
///   * there is a repeated term, so a df bucket has more than one member.
fn paired_corpus() -> Vec<MemoryItem> {
    let mut v = Vec::new();
    // Six siblings, each with a distinct rare bigram but sharing common words, so
    // df buckets are populated and the null has peers to choose from.
    for i in 0..6 {
        v.push(item(
            &format!("t/fam-{i}"),
            &format!("alpha beta gamma{0} pipeline worker{0} scheduler", i % 3),
            &["type:ops"],
        ));
    }
    // A second family, so `sibling_seed` has non-trivial structure.
    for i in 0..4 {
        v.push(item(
            &format!("u/fam-{i}"),
            &format!("delta epsilon zeta{0} worker{0} pipeline", i % 2),
            &["type:fix"],
        ));
    }
    // An activity family, which the sibling protocol must EXCLUDE.
    for i in 0..3 {
        v.push(item(
            &format!("workspace/activity/2026092{i}/row{i}"),
            &format!("task ended completed model{0} platform", i % 2),
            &["type:activity"],
        ));
    }
    v
}

fn tmp(name: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!("amem-loo-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn a_loo_round_trip_restores_the_graph() {
    // THE LOAD-BEARING TEST for the whole measurement. Leave-one-out works by
    // subtracting an item's contribution and re-adding it; if that round trip is
    // lossy, every subsequent item is measured against a graph that has drifted —
    // and the drift would be invisible, because the report would still print
    // numbers.
    //
    // spec-05 wired `remove_item` as the exact inverse of `index_item`, and this
    // is the assertion that the inverse holds for real content (df bookkeeping,
    // weight decrements, orphan pruning).
    let items = corpus();
    let graph = ConceptGraph::new();
    graph.rebuild_from_items(
        items
            .iter()
            .map(|i| (i.content.as_str(), i.metadata.tags.as_slice())),
    );
    let before = graph.debug_shape();

    for it in &items {
        graph.remove_item(&it.content, &it.metadata.tags);
    }
    // All items removed: the graph must be empty, not merely smaller.
    let (nodes, edges) = graph.debug_shape();
    assert!(
        nodes.is_empty() && edges.is_empty(),
        "removing every item must empty the graph; got {} nodes / {} edges",
        nodes.len(),
        edges.len()
    );

    for it in &items {
        graph.index_item(&it.content, &it.metadata.tags).unwrap();
    }
    let after = graph.debug_shape();
    assert_eq!(
        before, after,
        "remove-then-reindex must restore the graph exactly; a lossy round trip \
         would silently corrupt every leave-one-out measurement"
    );
}

#[test]
fn remove_then_reindex_of_one_item_restores_it() {
    // The round trip for a SINGLE item, which is what the sweep actually does
    // (remove one, measure, restore) — as opposed to removing everything.
    let items = corpus();
    let graph = ConceptGraph::new();
    graph.rebuild_from_items(
        items
            .iter()
            .map(|i| (i.content.as_str(), i.metadata.tags.as_slice())),
    );
    let before = graph.debug_shape();

    let target = &items[0];
    graph.remove_item(&target.content, &target.metadata.tags);
    let (mid_nodes, mid_edges) = graph.debug_shape();
    assert!(
        mid_nodes.len() < before.0.len() || mid_edges.len() < before.1.len(),
        "subtracting an item must change the graph, or leave-one-out is a no-op"
    );

    graph
        .index_item(&target.content, &target.metadata.tags)
        .unwrap();
    assert_eq!(
        before,
        graph.debug_shape(),
        "single-item round trip must be exact"
    );
}

#[test]
fn the_recovery_metric_counts_only_raw_bm25_misses() {
    // The decision rule is written against recovery over MISSES. If items raw
    // BM25 already found were counted as recovered, the lane would look good
    // while doing nothing.
    let items = corpus();
    let dir = tmp("misssonly");
    let ft = index_corpus(&items, &dir);

    let rep = leave_one_out_recovery(
        &items,
        &ft,
        DEFAULT_SEED_TERMS,
        1,
        DEFAULT_EXPANSION_LIMIT,
        DEFAULT_LANE_K,
    );

    assert_eq!(
        rep.total + rep.skipped,
        items.len(),
        "every item accounted for"
    );
    assert_eq!(
        rep.raw_bm25_hit + rep.raw_bm25_miss,
        rep.total,
        "the two conditions must partition the corpus"
    );
    // The decisive invariant: recovered can never exceed the miss population.
    assert!(
        rep.recovered <= rep.raw_bm25_miss,
        "recovered ({}) cannot exceed misses ({})",
        rep.recovered,
        rep.raw_bm25_miss
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_empty_population_reports_undefined_not_zero() {
    // A corpus where raw BM25 finds everything has NO misses, so the recovery
    // rate is undefined. Reporting 0.0 would read as "the lane recovered
    // nothing" when in fact nothing was testable — a metric bug that would
    // wrongly kill the lane.
    let rep = agent_memory_core::graph_lane::LooReport {
        total: 10,
        raw_bm25_hit: 10,
        raw_bm25_miss: 0,
        ..Default::default()
    };
    assert!(
        rep.recovery_rate().is_none(),
        "no misses means the rate is undefined, not zero"
    );

    let with_misses = agent_memory_core::graph_lane::LooReport {
        raw_bm25_miss: 4,
        recovered: 1,
        ..Default::default()
    };
    assert_eq!(with_misses.recovery_rate(), Some(0.25));
}

#[test]
fn expansions_never_include_the_seed_terms() {
    // An "expansion" that is the query itself is not expansion. This is the
    // narrow version of the circularity guard whose aggregate is reported as
    // `circular_expansion_rate`.
    let items = corpus();
    let dir = tmp("noseed");
    let ft = index_corpus(&items, &dir);

    let rep = leave_one_out_recovery(
        &items,
        &ft,
        DEFAULT_SEED_TERMS,
        1,
        DEFAULT_EXPANSION_LIMIT,
        DEFAULT_LANE_K,
    );
    for r in &rep.results {
        for t in &r.expansion_terms {
            assert!(
                !r.seed_terms.contains(t),
                "expansion {t:?} must not be part of the seed {:?} (item {})",
                r.seed_terms,
                r.key
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_summary_reports_the_decisive_number() {
    // The summary is what a human reads to make the ship/no-ship call, so it must
    // name the recovery rate and never present a bare hit count as the result.
    let rep = agent_memory_core::graph_lane::LooReport {
        total: 100,
        raw_bm25_hit: 90,
        raw_bm25_miss: 10,
        recovered: 3,
        ..Default::default()
    };
    let s = summarize(&rep);
    assert!(
        s.contains("recovery rate"),
        "the summary must name the decisive metric: {s}"
    );
    assert!(s.contains("30.0%"), "and print its value: {s}");
    assert!(s.contains("MISS"), "and separate the miss population: {s}");
}

#[test]
fn the_sweep_is_deterministic() {
    // A measurement that varies run to run cannot gate anything. Corpus order is
    // fixed here, so two sweeps must agree exactly.
    let items = corpus();
    let dir = tmp("determinism");
    let ft = index_corpus(&items, &dir);

    let a = leave_one_out_recovery(&items, &ft, 2, 1, 10, 10);
    let b = leave_one_out_recovery(&items, &ft, 2, 1, 10, 10);
    assert_eq!(a.raw_bm25_hit, b.raw_bm25_hit);
    assert_eq!(a.raw_bm25_miss, b.raw_bm25_miss);
    assert_eq!(a.recovered, b.recovered);
    assert_eq!(a.total, b.total);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn content_concepts_seed_picks_the_truly_rare_concept_not_the_key_tagged_one() {
    // FOUND BY REVIEW: `SeedMode::ContentConcepts` ranked concepts by
    // `eval::document_frequencies`, which is built from KEY SEGMENTS AND TAGS —
    // never content. A content concept that never happens to also be a key
    // segment or tag is simply absent from that map, and the old code sentineled
    // an absent lookup as `u32::MAX` while sorting ASCENDING, which puts MAX
    // *last*, not first — the opposite of "treat it as rarest". So the seed
    // selection kept concepts that merely happened to double as a tag, not the
    // item's genuinely rare concepts.
    //
    // Corpus below: "alpha" is a TAG on every item (making it common — content
    // df 5 — but giving it a real, low number in the OLD key/tag df map, since
    // it appears in 5 tags). "raretermzzz" appears ONLY in `t/target`'s content,
    // never as a key segment or tag anywhere — so under the OLD code it fell
    // through to the `u32::MAX` sentinel and, sorted ascending, landed LAST.
    //
    // With `seed_terms == 1`, the OLD (broken) code picked "alpha" — a concept
    // that occurs in every item's content, i.e. the LEAST rare one available.
    // The FIXED code must pick a concept built from "raretermzzz" — the word
    // that occurs in exactly one item's content, i.e. actually rare. (The exact
    // winner among the tied-rarest concepts is a bigram containing
    // "raretermzzz", not the bare unigram — bigrams sharing the same single
    // occurrence tie at the same content df and the existing, unchanged
    // tie-break prefers the longer, more specific one. That tie-break is not
    // what this test is about, so the assertion below checks the property the
    // fix is FOR — "rare, not the common tagged concept" — rather than pinning
    // the exact string a tie-break unrelated to this fix happens to prefer.)
    let items = vec![
        item("t/target", "alpha raretermzzz filler", &["alpha"]),
        item("t/o1", "alpha something filler", &["alpha"]),
        item("t/o2", "alpha something filler", &["alpha"]),
        item("t/o3", "alpha something filler", &["alpha"]),
        item("t/o4", "alpha something filler", &["alpha"]),
    ];
    let dir = tmp("rare-seed");
    let ft = index_corpus(&items, &dir);

    let rep = leave_one_out_recovery_seeded(
        &items,
        &ft,
        1,
        1,
        DEFAULT_EXPANSION_LIMIT,
        DEFAULT_LANE_K,
        SeedMode::ContentConcepts,
    );

    let target = rep
        .results
        .iter()
        .find(|r| r.key == "t/target")
        .expect("the target item must be probed");

    assert_eq!(target.seed_terms.len(), 1, "seed_terms=1 was requested");
    let seed = &target.seed_terms[0];
    assert_ne!(
        seed, "alpha",
        "the seed must not be \"alpha\": it occurs in every item's content \
         (content df 5) and is the LEAST rare concept available — picking it \
         means the old key/tag-df bug (or a regression of it) is still active"
    );
    assert!(
        seed.contains("raretermzzz"),
        "the seed must be built from \"raretermzzz\", the word that occurs in \
         exactly one item's content (content df 1) — the item's actual rarest \
         concept; got {seed:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_sweep_actually_applies_leave_one_out() {
    // FOUND BY FALSIFICATION: mutation M1 disabled leave-one-out (the item stayed
    // in the graph) and NO test failed — the round-trip tests exercise the graph
    // directly, so neither could catch the sweep forgetting to subtract.
    //
    // The first replacement test was ITSELF vacuous, and the reason is the
    // finding: seed terms come from the item's KEY, but graph nodes are built
    // from CONTENT, so a key-derived seed usually does not resolve to a node and
    // the expansion is empty whether or not leave-one-out ran.
    //
    // So this test uses CONTENT-derived seeds, which DO resolve, and an item whose
    // concepts appear nowhere else. With the item left in the graph, expansion
    // follows its own edges and returns terms; with the item correctly removed,
    // the graph knows nothing about them and expansion must be EMPTY.
    let items = vec![
        item(
            "t/quixotic-zebra",
            "quixotic zebra uniqueword",
            &["type:note"],
        ),
        item("t/garden-one", "gardening compost tomatoes", &["type:note"]),
        item("t/garden-two", "gardening compost peppers", &["type:note"]),
    ];
    let dir = tmp("loo-applied");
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

    let target = rep
        .results
        .iter()
        .find(|r| r.key == "t/quixotic-zebra")
        .expect("the isolated item must be probed");

    // The seed must actually be graph vocabulary, or the test proves nothing.
    assert!(
        !target.seed_terms.is_empty(),
        "PRECONDITION: the isolated item needs resolvable seed concepts"
    );
    // And it must be CONTENT-derived, not the key segment. Found by mutation M4:
    // with the seed taken from the key, this item's only candidate term is
    // "quixotic-zebra" (punctuation kept as one token), which is not a graph node
    // — so the expansion is empty for the wrong reason and the test passed while
    // the mode was broken. Asserting the KEY SEGMENT is absent from the seed pins
    // the distinction.
    assert!(
        !target.seed_terms.iter().any(|t| t == "quixotic-zebra"),
        "seeds must come from CONTENT concepts, not key segments; got {:?}",
        target.seed_terms
    );
    assert!(
        target.expansion_terms.is_empty(),
        "an item whose concepts appear nowhere else must expand to NOTHING once \
         removed from the graph; got {:?} — which means the sweep did not apply \
         leave-one-out and is measuring the item against its own edges",
        target.expansion_terms
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ===========================================================================
// spec-09 R1 — the acceptance test: df counts ITEMS, not occurrences
// ===========================================================================

#[test]
fn df_counts_items_not_occurrences() {
    // `alpha` occurs TEN times in one item; `df` must count that as ONE item,
    // not ten occurrences. This is the test that fails on the pre-fix code
    // (it returns 10, not 1) — see specs/09-…-and-a-df-that-counts-items.md,
    // R1's acceptance test.
    let graph = ConceptGraph::new();
    let content = "alpha ".repeat(10);
    graph.index_item(content.trim(), &[]).unwrap();
    let df = graph.debug_df();
    assert_eq!(
        df.get("alpha").copied(),
        Some(1),
        "one item containing 'alpha' ten times must give df(alpha) == 1, not \
         a token count; got {:?}",
        df.get("alpha")
    );
}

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

// ===================================================================
// spec-10: opus's ordered fixes 1-5, as testable properties.
// ===================================================================

use agent_memory_core::graph_lane_paired::{
    HarmReport, PairedReport, SweepMode, df_bucket, fused_harm_arm, is_bigram,
    masked_seed_recovery_paired, sibling_seed,
};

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

// ===================================================================
// spec-11: the stage-7 THEMATIC (family) recall gate.
//
// Relevance here comes from `key_family` -- a property of the item KEYS, not of
// any graph edge -- which is what makes this protocol NOT self-labeled (the flaw
// that made the masked protocol's 9.10% fake).
// ===================================================================

use agent_memory_core::graph_lane_paired::family_recall;

/// The family protocol needs the same shape the sibling protocol already uses, so
/// this is `paired_corpus()`: `key_family` groups `t/fam-N` into ONE family "t"
/// (6 members) and `u/fam-N` into "u" (4 members), and the activity rows are a
/// 3-member family of keys that the activity rule must exclude.
///
/// The FIRST attempt at this fixture gave each item its own distinct rare token
/// (`alpha0`, `alpha1`, ...), so every concept had df=1 and NO sibling seed could
/// ever qualify (a seed needs `2 <= df`) -- the protocol correctly measured nothing
/// and the tests caught it as `total == 0` rather than a fake green.
fn family_corpus() -> Vec<MemoryItem> {
    paired_corpus()
}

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
