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
    DEFAULT_EXPANSION_LIMIT, DEFAULT_LANE_K, DEFAULT_SEED_TERMS, SeedMode, index_corpus,
    leave_one_out_recovery, leave_one_out_recovery_seeded, summarize,
};
use agent_memory_core::types::{MemoryItem, MemoryScope, Metadata};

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
