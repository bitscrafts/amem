use std::collections::{HashMap, HashSet};

use crate::fulltext::FulltextIndex;
use crate::graph::ConceptGraph;
use crate::types::MemoryItem;

/// One item's leave-one-out result, kept whole so a failure is inspectable.
#[derive(Debug, Clone)]
pub struct LooResult {
    pub key: String,
    /// The rare concepts the query was built from.
    pub seed_terms: Vec<String>,
    /// Terms the graph proposed, minus the seed.
    pub expansion_terms: Vec<String>,
    /// Did plain BM25 over the seed terms find it?
    pub raw_bm25_hit: bool,
    /// Did BM25 over the EXPANSION terms alone find it?
    pub graph_lane_hit: bool,
    /// Expansion terms that also occur in the item's own content. Reported
    /// because those are the terms that could make the lane look good for the
    /// wrong reason; see [`LooReport::circular_expansion_rate`].
    pub circular_terms: usize,
}

/// Aggregate over a leave-one-out run.
#[derive(Debug, Clone, Default)]
pub struct LooReport {
    pub total: usize,
    /// Items plain BM25 already found (the lane is not needed for these).
    pub raw_bm25_hit: usize,
    /// Items raw BM25 MISSED — the only population where the lane can matter.
    pub raw_bm25_miss: usize,
    /// Of those misses, how many the expansion lane recovered. **The number the
    /// C48 decision rule is written against.**
    pub recovered: usize,
    /// Items with no usable seed concepts (reported, never silently dropped).
    pub skipped: usize,
    /// Sum of `circular_terms` across results, and the total expansion terms,
    /// for reporting how much of any gain came from the item's own vocabulary.
    pub circular_terms: usize,
    pub expansion_terms: usize,
    pub results: Vec<LooResult>,

    /// spec-09 R3: total seed terms chosen across every non-skipped item —
    /// the population the diagnostics below are counted over.
    pub seeds_chosen: usize,
    /// spec-09 R3: of `seeds_chosen`, how many had `df == 1` in the
    /// vocabulary the seed mode ranked against. A `df == 1` seed's node
    /// cannot survive its OWN leave-one-out subtraction (Defect 1 / F1 — see
    /// the module doc comment): `remove_item` drives its edges to 0,
    /// `prune_orphans` deletes the node, and `related()` on that node then
    /// returns `[]` regardless of scoring. This counter makes that failure
    /// mode visible instead of silently producing an empty expansion.
    pub seeds_with_df1: usize,
    /// spec-09 R3: items whose expansion came back completely empty, for
    /// ANY reason (a `df == 1` seed is the dominant one measured, but this
    /// counter does not itself diagnose which reason applied to which item).
    pub items_with_empty_expansion: usize,

    /// spec-09 R6 (harm arm): items the lane query would find that the raw
    /// query missed (== `recovered`, restated at the arm level so a masked
    /// run's `LooReport` is self-describing without cross-referencing
    /// `recovered`/`raw_bm25_miss`).
    pub gained: usize,
    /// spec-09 R6 (harm arm): items the RAW query found that the lane query
    /// (used alone, as `masked_seed_recovery` does) would have MISSED — the
    /// failure mode external evidence (arXiv:2608.28978, specific-turn recall
    /// 0.911 -> 0.607) says dominates: replacing a working literal query with
    /// an expanded one can cost hits, not just fail to gain them.
    pub lost: usize,
}

impl LooReport {
    /// The recovery rate over raw-BM25 misses — the decisive metric.
    ///
    /// `None` when there were no misses: a rate over an empty population is
    /// undefined, and reporting 0.0 would read as failure.
    pub fn recovery_rate(&self) -> Option<f64> {
        if self.raw_bm25_miss == 0 {
            None
        } else {
            Some(self.recovered as f64 / self.raw_bm25_miss as f64)
        }
    }

    /// What fraction of proposed expansion terms also appear in the target's own
    /// content. High values mean the lane is leaning on vocabulary the item
    /// already had — i.e. it partially re-finds what raw BM25 could have.
    pub fn circular_expansion_rate(&self) -> f64 {
        if self.expansion_terms == 0 {
            0.0
        } else {
            self.circular_terms as f64 / self.expansion_terms as f64
        }
    }
}

/// WHERE the seed terms come from.
///
/// This distinction invalidated the first run of this measurement, and is kept
/// explicit so it cannot be lost again.
///
/// * [`SeedMode::KeySegments`] — `eval::rarest_terms`, built from **key segments
///   and non-`type:` tags**. This is right for the no-loss probe (it asks "is
///   this item findable by the words a person would type?"), but it is WRONG for
///   the graph lane: graph nodes come from `graph::concept_sequence`, which
///   tokenizes **content** on non-alphanumeric characters. Measured on the live
///   corpus 2026-09-23: only **21.0%** of key-segment seed terms resolve to a
///   graph node, and **59.1% of items have ZERO resolvable seeds** — so
///   `expand_query` was being handed terms the graph does not contain and
///   correctly returned nothing. A 1.6% recovery rate under this mode measures
///   **broken seeding**, not the lane.
/// * [`SeedMode::ContentConcepts`] — `graph::extract_concepts` output, which IS
///   graph vocabulary by construction (**100%** resolvable, measured). This is
///   what the register describes when it says to query with "an item's two rarest
///   **concepts**". This is the honest mode for the gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeedMode {
    /// Rare terms from the item's KEY (what a person would search for).
    KeySegments,
    /// Rare CONCEPTS from the item's CONTENT (what the graph is built from).
    ContentConcepts,
}

/// spec-09 R5: which arm of [`masked_seed_recovery`] is running.
///
/// `Raw - Null` is the only thing that makes a masked-recovery rate
/// interpretable: without a null control, a rate has no baseline to say
/// whether the graph's real adjacency is doing anything a same-rarity random
/// concept would not also do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arm {
    /// Rank by the graph's raw edge weight — today's `related()`.
    Raw,
    /// A deterministic, frequency-matched (same item-df bucket) concept that
    /// is NOT the graph's actual pick — the control `Raw` is measured against.
    Null,
}

/// How many rarest terms seed the query. The register specifies TWO ("an item's
/// two rarest concepts"); a parameter so a wider seed can be measured rather
/// than argued about.
pub const DEFAULT_SEED_TERMS: usize = 2;

/// Expansion breadth (terms taken from the graph) and lane depth (k).
pub const DEFAULT_EXPANSION_LIMIT: usize = 10;
pub const DEFAULT_LANE_K: usize = 10;

/// The result of one leave-one-out sweep, plus the index used.
pub struct LooRun {
    pub report: LooReport,
}

/// Run the leave-one-out lexical-recovery measurement over `items`.
///
/// The caller supplies `index`, a fulltext index of exactly `items` — built once
/// by the caller because the corpus does not vary per item.
pub fn leave_one_out_recovery(
    items: &[MemoryItem],
    index: &FulltextIndex,
    seed_terms: usize,
    hop: usize,
    expansion_limit: usize,
    lane_k: usize,
) -> LooReport {
    leave_one_out_recovery_seeded(
        items,
        index,
        seed_terms,
        hop,
        expansion_limit,
        lane_k,
        SeedMode::KeySegments,
    )
}

/// As [`leave_one_out_recovery`], but with an explicit [`SeedMode`].
///
/// The gate's honest mode is [`SeedMode::ContentConcepts`]; `KeySegments` is kept
/// because it is the no-loss probe's vocabulary and the contrast between the two
/// is itself the finding.
#[allow(clippy::too_many_arguments)]
pub fn leave_one_out_recovery_seeded(
    items: &[MemoryItem],
    index: &FulltextIndex,
    seed_terms: usize,
    hop: usize,
    expansion_limit: usize,
    lane_k: usize,
    mode: SeedMode,
) -> LooReport {
    use crate::eval::{document_frequencies, rarest_terms};

    let df = document_frequencies(items);
    // KEY/TAG vocabulary (above) cannot rank CONTENT concepts: a content concept
    // that never happens to also be a key segment or tag is simply absent from
    // `df`, which is a fact about `df`'s source, not about the concept's rarity.
    // `ContentConcepts` needs frequency over the SAME vocabulary the graph is
    // built from — content — so it gets its own map.
    let content_df = content_document_frequencies(items);
    let mut rep = LooReport::default();

    // ONE graph for the whole sweep; each item is subtracted and restored.
    let graph = ConceptGraph::new();
    {
        let all = items
            .iter()
            .map(|i| (i.content.as_str(), i.metadata.tags.as_slice()));
        graph.rebuild_from_items(all);
    }

    for item in items {
        let seed = match mode {
            SeedMode::KeySegments => rarest_terms(item, &df, seed_terms),
            // Rare CONCEPTS from content: restrict to the item's own concepts and
            // take the rarest by corpus df, mirroring `rarest_terms` but over
            // graph vocabulary rather than key vocabulary.
            SeedMode::ContentConcepts => {
                let mut c = crate::graph::extract_concepts(&item.content, &item.metadata.tags);
                c.sort_by(|a, b| {
                    // Rarer first: a LOWER content-document-frequency sorts
                    // earlier, so `truncate` below keeps the rarest. A concept
                    // absent from `content_df` cannot occur — every concept this
                    // loop considers came from `extract_concepts` over this same
                    // corpus, so it was necessarily counted at least once — but
                    // `unwrap_or(0)` still makes the absent case sort FIRST
                    // (0 is lower than every real, >=1 count), i.e. rarest, not
                    // last. This is the direction the previous `u32::MAX`
                    // sentinel got backwards: MAX sorts LAST under `da.cmp(&db)`
                    // ascending, which pushed exactly the concepts that most
                    // needed to be treated as rare to the end of the list, where
                    // `truncate` below drops them.
                    let da = content_df.get(a).copied().unwrap_or(0);
                    let db = content_df.get(b).copied().unwrap_or(0);
                    da.cmp(&db)
                        .then_with(|| b.len().cmp(&a.len()))
                        .then_with(|| a.cmp(b))
                });
                c.truncate(seed_terms);
                c
            }
        };
        if seed.is_empty() {
            rep.skipped += 1;
            continue;
        }
        rep.total += 1;

        // spec-09 R3: seed diagnostics, over the SAME vocabulary the mode
        // ranked the seed against (KeySegments -> `df`, ContentConcepts ->
        // `content_df`) — using the wrong map here would misreport a seed's
        // rarity relative to the map that never chose it.
        rep.seeds_chosen += seed.len();
        let seed_df_source = match mode {
            SeedMode::KeySegments => &df,
            SeedMode::ContentConcepts => &content_df,
        };
        rep.seeds_with_df1 += seed
            .iter()
            .filter(|t| seed_df_source.get(*t).copied().unwrap_or(0) == 1)
            .count();

        // 1. Raw BM25 over the seed terms — the baseline the lane must beat.
        let raw_query = seed.join(" ");
        let raw_hit = contains(index, &raw_query, &item.key, lane_k);

        // 2. Make the graph "without this item" by subtracting its exact
        //    contribution, then measure, then restore. Faithfulness of the round
        //    trip is asserted by `a_loo_round_trip_restores_the_graph`.
        graph.remove_item(&item.content, &item.metadata.tags);

        // 3. Expand the item's own rare concepts in the reduced graph.
        let mut expansion = graph.expand_query(&seed, hop, expansion_limit);
        expansion.retain(|t| !seed.contains(t));

        // spec-09 R3: this is Defect 1 made visible — an item whose
        // expansion came back with NOTHING to query, for any reason. The
        // control (`the_report_counts_empty_expansion`) requires this stay 0
        // when seeds genuinely have `df >= 2`, so it must be counted from
        // the ACTUAL post-subtraction expansion, never assumed from the
        // seed's df alone.
        if expansion.is_empty() {
            rep.items_with_empty_expansion += 1;
        }

        // 4. Did BM25 over the EXPANSION TERMS ALONE find it?
        let lane_query = expansion.join(" ");
        let lane_hit = !expansion.is_empty() && contains(index, &lane_query, &item.key, lane_k);

        // Circularity: how many expansion terms the item's own content already
        // contains. A term the item already had is not evidence of new signal.
        let own: HashSet<&str> = item.content.split_whitespace().collect();
        let circular = expansion
            .iter()
            .filter(|t| own.contains(t.as_str()))
            .count();

        // 5. Restore, so the next item sees the full graph.
        let _ = graph.index_item(&item.content, &item.metadata.tags);

        if raw_hit {
            rep.raw_bm25_hit += 1;
        } else {
            rep.raw_bm25_miss += 1;
            if lane_hit {
                rep.recovered += 1;
            }
        }
        rep.circular_terms += circular;
        rep.expansion_terms += expansion.len();

        rep.results.push(LooResult {
            key: item.key.clone(),
            seed_terms: seed,
            expansion_terms: expansion,
            raw_bm25_hit: raw_hit,
            graph_lane_hit: lane_hit,
            circular_terms: circular,
        });
    }

    rep
}

/// spec-09 R4: whether every "word" (unigram constituent) of `concept` is
/// absent from `item`'s key, tags AND content.
///
/// A bigram like `"word1_word2"` is split on `_` so each constituent is
/// checked individually — checking the joined string alone would let a
/// concept through whose constituent words the item plainly contains (the
/// item's key/tags/content never literally contain an underscore-joined
/// bigram, so a whole-string check would be vacuous for bigrams).
pub(crate) fn masked_eligible(concept: &str, item: &MemoryItem) -> bool {
    let key_lc = item.key.to_lowercase();
    let content_lc = item.content.to_lowercase();
    let tags_lc: Vec<String> = item
        .metadata
        .tags
        .iter()
        .map(|t| t.to_lowercase())
        .collect();
    concept.split('_').all(|part| {
        !key_lc.contains(part)
            && !content_lc.contains(part)
            && !tags_lc.iter().any(|t| t.contains(part))
    })
}

/// Deterministic pseudo-index into a slice of length `modulus`, keyed by
/// `seed` (here always an item key). FNV-1a: no dependency, no RNG, and
/// stable across runs of the same binary — which is exactly what
/// [`Arm::Null`] needs (R5's determinism guardrail: "a null arm that changes
/// between runs makes every comparison unfalsifiable").
fn deterministic_index(seed: &str, modulus: usize) -> usize {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in seed.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    (h as usize) % modulus
}
