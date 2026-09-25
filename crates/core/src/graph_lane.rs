//! THE GATE FOR C48 — does the concept graph earn a retrieval lane?
//!
//! Register C48 requires proof BEFORE wiring: *"prove it first with
//! leave-one-out lexical recovery (label-free: query with an item's two rarest
//! concepts against a graph built without that item, and measure how often it
//! surfaces when raw BM25 missed it). If the lane does not beat raw BM25
//! decisively, do not ship the lane."*
//!
//! This implements exactly that measurement, in-process, because the question
//! is not expressible over HTTP: it needs a graph built WITHOUT the target item,
//! and the serving graph always contains every live item.
//!
//! ## Why leave-one-out at all
//!
//! An item's rarest concepts co-occur with its other concepts BY CONSTRUCTION —
//! that is how the edges were made. Asking "does expansion from an item's
//! concepts reach that item?" would measure the construction, not the
//! usefulness: the item would be found because its own edges point at it. The
//! only honest question is whether the graph's OTHER items carry enough signal
//! to surface this one.
//!
//! ## The two conditions, and why only the second decides
//!
//! * `raw_bm25_hit` — the item's own rare terms already find it. The lane is not
//!   needed here; counting these would inflate the benefit.
//! * `graph_lane_hit` — expansion terms ALONE (BM25 over the expansion terms,
//!   never appended to the query, never re-embedded) find it **when raw BM25
//!   missed it**. This is the RECOVERY rate, and the register's decision rule is
//!   written against it.
//!
//! ## How leave-one-out is made affordable
//!
//! Rebuilding the graph per item is O(n²) — ~1,100 rebuilds at ~30 s each is
//! hours, and building a fresh tantivy index per query is worse. Instead:
//!
//!   * the fulltext index is built ONCE (the corpus does not change per item);
//!   * the graph is built once, and for each item it is made to be "without that
//!     item" by [`ConceptGraph::remove_item`], measured, then restored with
//!     [`ConceptGraph::index_item`].
//!
//! `remove_item` is the exact inverse of `index_item` (that inverse is what
//! spec-05 wired at all removal paths), and `a_loo_round_trip_restores_the_graph`
//! asserts the round trip is byte-identical, so the subtraction is faithful
//! rather than assumed.
//!
//! ## No embedder, no network, no LLM
//!
//! The proposed lane is deliberately lexical (the old `retrieve_related`
//! appended expansion terms to the query string and re-embedded, dragging the
//! vector toward the corpus centroid — register C48). Measuring the proposed lane
//! needs only tantivy + the graph, both local.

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

/// Document frequency of graph CONCEPTS (not key/tag terms) across `items`:
/// how many items' `extract_concepts` output contains each concept.
///
/// This is the correct rarity source for [`SeedMode::ContentConcepts`], as
/// opposed to `eval::document_frequencies` (built from key segments and tags —
/// the right vocabulary for [`SeedMode::KeySegments`], but not for content
/// concepts, most of which never happen to also be a key segment or tag).
/// `extract_concepts` already returns the per-item SET of concepts (deduplicated
/// by construction — see its own doc comment), so each concept is counted at
/// most once per item here, matching `document_frequencies`' "true item count,
/// not a token count" contract.
fn content_document_frequencies(items: &[MemoryItem]) -> HashMap<String, u32> {
    let mut df: HashMap<String, u32> = HashMap::new();
    for item in items {
        for concept in crate::graph::extract_concepts(&item.content, &item.metadata.tags) {
            *df.entry(concept).or_insert(0) += 1;
        }
    }
    df
}

fn contains(index: &FulltextIndex, query: &str, key: &str, k: usize) -> bool {
    index
        .search(query, k)
        .map(|hits| hits.iter().any(|(hit, _)| hit == key))
        .unwrap_or(false)
}

/// Build a fulltext index over `items` in a fresh temp dir (caller owns cleanup).
///
/// Indexed with the SAME identity terms production uses (key + content + tags),
/// so the lane sees the corpus as it really is.
pub fn index_corpus(items: &[MemoryItem], dir: &std::path::Path) -> FulltextIndex {
    let ft = FulltextIndex::open_or_create(dir).expect("temp fulltext");
    for item in items {
        let _ = ft.index_item(&item.key, &item.content, &item.metadata.tags);
    }
    ft.commit().expect("commit");
    ft
}

/// Load the live corpus for the harness from a data directory.
///
/// Deliberately READ-ONLY and expected to be pointed at a COPY of the store:
/// redb is single-writer, so opening the production store would fail or contend
/// with the running service.
///
/// `data_dir` is the DIRECTORY holding `agent-memory.redb` (that is what
/// [`crate::store::RedbStore::open`] takes — passing the file path makes it try
/// to create a directory with the file's name).
pub fn load_corpus(data_dir: &std::path::Path) -> Vec<MemoryItem> {
    let store = crate::store::RedbStore::open(data_dir).expect("open store copy");
    let keys = store.list_all_keys().expect("list keys");
    store
        .get_items_batch(&keys)
        .expect("batch")
        .into_iter()
        .flatten()
        .collect()
}

/// Human-readable summary of a run.
pub fn summarize(rep: &LooReport) -> String {
    let mut s = String::new();
    s.push_str(&format!("corpus: {} items\n", rep.total));
    s.push_str(&format!(
        "  raw BM25 hit   : {} ({:.1}%)\n",
        rep.raw_bm25_hit,
        100.0 * rep.raw_bm25_hit as f64 / rep.total.max(1) as f64
    ));
    s.push_str(&format!(
        "  raw BM25 MISS  : {}  (the only population where the lane can matter)\n",
        rep.raw_bm25_miss
    ));
    s.push_str(&format!(
        "  RECOVERED      : {} of {} misses\n",
        rep.recovered, rep.raw_bm25_miss
    ));
    match rep.recovery_rate() {
        Some(r) => s.push_str(&format!("  recovery rate  : {:.1}%\n", 100.0 * r)),
        None => s.push_str("  recovery rate  : UNDEFINED (no misses to recover)\n"),
    }
    s.push_str(&format!(
        "  circularity    : {:.1}% of expansion terms already in the item's own content\n",
        100.0 * rep.circular_expansion_rate()
    ));
    if rep.skipped > 0 {
        s.push_str(&format!("  skipped        : {}\n", rep.skipped));
    }
    s
}
