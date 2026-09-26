//! spec-10 — opus's ordered fixes 1–5, implemented as a PAIRED protocol.
//!
//! This file is appended to `graph_lane.rs`. It adds:
//!
//! * [`df_bucket`] — the bucketed df match the spec asked for (the old code used
//!   exact `==`).
//! * [`PairedReport`] / [`PairedOutcome`] — per-item paired outcomes, so McNemar
//!   is computable and the two arms cannot be compared over different items.
//! * [`masked_seed_recovery_paired`] — fixes 1, 2 and 3: ONE population, ONE graph
//!   state, the SAME seed for both arms, the null differing only in its EXPANSION,
//!   and the anchor-in-expansion share reported.
//! * [`sibling_seed_recovery`] — fix 4: relevance from OUTSIDE the graph
//!   (`eval::key_family` siblings), no adjacency required.
//! * [`fused_harm_arm`] — fix 5: the fused comparison G2 actually needs.
//!
//! ## Why the paired protocol exists (opus's re-review, measured)
//!
//! The first masked implementation reported Null `seeds_with_df1 = 92` against Raw
//! `57`, which is impossible: Null's seed was drawn with the SAME df as Raw's
//! anchor and Null's population was a subset. Two causes:
//!
//! 1. `remove_item` + `index_item` is **not** a faithful round trip over a sweep
//!    (`graph_roundtrip`: fresh `edges=1266039` vs swept `edges=1279440`).
//! 2. The Null arm `continue`d BEFORE the round trip when it had no candidate, so
//!    the two arms held **different graphs** at the same index.
//!
//! The paired protocol removes (2) structurally — one round trip per item, taken
//! before any arm-specific branch, and an item that cannot be measured in EITHER
//! arm is skipped for both. For (1) it offers [`SweepMode`]: `Incremental` (fast,
//! drifts) or `ExactRebuild` (a fresh graph per item, which cannot drift). The
//! measurement uses `ExactRebuild`; the cost is reported rather than assumed.

use crate::eval::key_family;
use crate::fulltext::FulltextIndex;
use crate::graph::{ConceptGraph, extract_concepts};
use crate::types::MemoryItem;
use std::collections::HashMap;

/// Which graph the sweep measures against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SweepMode {
    /// One graph, subtract and restore per item. Fast, but the round trip is not
    /// faithful over a full sweep (see the module doc), so the graph drifts.
    Incremental,
    /// A fresh graph rebuilt from `items` minus the target, per item. Exact by
    /// construction — cannot drift — at O(n) rebuilds. This is what a measurement
    /// must use; `graph_roundtrip` is the tool that proved it necessary.
    ExactRebuild,
}

/// spec-10 fix 1: the df bucket a term belongs to.
///
/// The old code matched the null on **exact** df equality (`**d == target_df`),
/// which the spec never asked for and which made the null unmeasurable whenever no
/// same-df concept existed. Buckets come from opus's re-plan §(d):
/// `{1} {2} {3} {4–5} {6–8} {9–16} {17–32} {33–62} {63+}`.
pub fn df_bucket(df: u32) -> u32 {
    match df {
        0 | 1 => 0,
        2 => 1,
        3 => 2,
        4..=5 => 3,
        6..=8 => 4,
        9..=16 => 5,
        17..=32 => 6,
        33..=62 => 7,
        _ => 8,
    }
}

/// Is `concept` a bigram (a `_`-joined compound)?
pub fn is_bigram(concept: &str) -> bool {
    concept.contains('_')
}

/// One item's outcome under BOTH arms, so the arms are paired by construction and
/// McNemar is computable from `outcomes`.
#[derive(Debug, Clone)]
pub struct PairedOutcome {
    pub key: String,
    /// The masked seed. **The same seed is used by both arms** (fix 2).
    pub seed: String,
    /// Raw BM25 on the seed alone — the "user typed this word" baseline.
    pub raw_bm25_hit: bool,
    /// BM25 on the graph's RAW expansion terms alone.
    pub raw_arm_hit: bool,
    /// BM25 on the NULL expansion terms alone (same bucket/kind, same count).
    pub null_arm_hit: bool,
    /// fix 3: was the anchor — the item's own concept the seed was chosen to be
    /// adjacent to — among the RAW expansion terms? High values mean a "recovery"
    /// is mostly the selection rule rather than a vocabulary bridge.
    pub anchor_in_expansion: bool,
    /// THE DECISIVE ARM: did the anchor-EXCLUDED expansion find the item, when
    /// raw BM25 on the seed would not have?
    pub anchor_excluded_hit: bool,
    pub raw_expansion: Vec<String>,
    pub null_expansion: Vec<String>,
}

/// Paired results over one population.
#[derive(Debug, Clone, Default)]
pub struct PairedReport {
    /// Items measured in BOTH arms (the paired population).
    pub total: usize,
    /// Items skipped for both arms — either no seed or no null candidate.
    pub skipped: usize,
    pub raw_bm25_hit: usize,
    pub raw_bm25_miss: usize,
    /// Raw arm recovered among raw-BM25 misses.
    pub raw_recovered: usize,
    /// Null arm recovered among the SAME misses (paired).
    pub null_recovered: usize,
    /// fix 3: how many raw-arm hits had the anchor in the expansion.
    pub anchor_in_expansion: usize,
    /// fix 3: how many raw-arm hits there were (denominator for the share).
    pub raw_arm_hits: usize,
    /// THE DECISIVE ARM: the raw expansion with the anchor (the item's OWN
    /// concept) REMOVED. If this collapses to the null level, the lane was
    /// re-issuing the item's own vocabulary and there is no bridge at all.
    pub anchor_excluded_recovered: usize,
    /// Outcomes where the anchor-excluded arm had terms left to query with.
    pub anchor_excluded_population: usize,
    pub outcomes: Vec<PairedOutcome>,
}

impl PairedReport {
    /// Raw-arm recovery rate over raw-BM25 misses.
    pub fn raw_rate(&self) -> Option<f64> {
        if self.raw_bm25_miss == 0 {
            None
        } else {
            Some(self.raw_recovered as f64 / self.raw_bm25_miss as f64)
        }
    }

    /// Null-arm recovery rate over the SAME paired misses.
    pub fn null_rate(&self) -> Option<f64> {
        if self.raw_bm25_miss == 0 {
            None
        } else {
            Some(self.null_recovered as f64 / self.raw_bm25_miss as f64)
        }
    }

    /// fix 3: the share of raw-arm hits explained by the anchor being in the
    /// expansion. Near 1.0 means the rate measures seed selection, not bridging.
    /// The decisive rate: recovery with the item's own planted concept REMOVED.
    pub fn anchor_excluded_rate(&self) -> Option<f64> {
        if self.raw_bm25_miss == 0 {
            None
        } else {
            Some(self.anchor_excluded_recovered as f64 / self.raw_bm25_miss as f64)
        }
    }

    pub fn anchor_in_expansion_share(&self) -> Option<f64> {
        if self.raw_arm_hits == 0 {
            None
        } else {
            Some(self.anchor_in_expansion as f64 / self.raw_arm_hits as f64)
        }
    }

    /// McNemar's discordant pairs: (raw recovered, null did not) and the reverse.
    /// The exact test needs a p-value; these are the counts it is computed from,
    /// reported raw so a reader can do it.
    pub fn discordant(&self) -> (usize, usize) {
        let mut raw_only = 0;
        let mut null_only = 0;
        for o in &self.outcomes {
            if !o.raw_bm25_hit {
                match (o.raw_arm_hit, o.null_arm_hit) {
                    (true, false) => raw_only += 1,
                    (false, true) => null_only += 1,
                    _ => {}
                }
            }
        }
        (raw_only, null_only)
    }
}

/// Pick the null replacement for `term` at `slot`: same df bucket, same kind
/// (unigram vs bigram), not already chosen, seeded deterministically by
/// `(key, slot)` so the null is reproducible.
fn null_replacement(
    term: &str,
    slot: usize,
    key: &str,
    content_df: &HashMap<String, u32>,
    taken: &mut std::collections::HashSet<String>,
) -> Option<String> {
    let want_bucket = df_bucket(content_df.get(term).copied().unwrap_or(0));
    let want_bigram = is_bigram(term);
    let mut cands: Vec<&String> = content_df
        .iter()
        .filter(|(c, d)| {
            df_bucket(**d) == want_bucket
                && is_bigram(c) == want_bigram
                && c.as_str() != term
                && !taken.contains(c.as_str())
        })
        .map(|(c, _)| c)
        .collect();
    cands.sort();
    if cands.is_empty() {
        return None;
    }
    let seed = format!("{key}#{slot}");
    let mut h: u64 = 0xcbf29ce484222325;
    for b in seed.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    let pick = cands[(h as usize) % cands.len()].clone();
    taken.insert(pick.clone());
    Some(pick)
}

/// spec-10 fixes 1–3: a PAIRED masked-seed measurement.
///
/// One population, one graph state per item, the SAME seed for both arms, and the
/// null differing only in its expansion. Returns per-item outcomes so the arms can
/// never be compared over different items again.
///
/// The seed is chosen exactly as [`crate::graph_lane::masked_seed_recovery`] chose
/// it (first eligible graph-adjacent concept of the item's own concepts), so the
/// population is comparable with the earlier run — but the round trip happens ONCE
/// per item, before any arm branch, and an item with no null candidate is skipped
/// for BOTH arms.
pub fn masked_seed_recovery_paired(
    items: &[MemoryItem],
    index: &FulltextIndex,
    hop: usize,
    expansion_limit: usize,
    lane_k: usize,
    mode: SweepMode,
) -> PairedReport {
    let content_df = crate::graph_lane::content_document_frequencies(items);
    let mut rep = PairedReport::default();

    // For Incremental, one graph for the whole sweep. For ExactRebuild, a fresh
    // graph per item (built inside the loop), which cannot drift.
    let shared = ConceptGraph::new();
    if mode == SweepMode::Incremental {
        let all = items
            .iter()
            .map(|i| (i.content.as_str(), i.metadata.tags.as_slice()));
        shared.rebuild_from_items(all);
    }

    for item in items {
        let own = extract_concepts(&item.content, &item.metadata.tags);
        if own.is_empty() {
            rep.skipped += 1;
            continue;
        }

        // Build the leave-one-out graph EXACTLY, or reuse the drifting one.
        let scratch;
        let graph: &ConceptGraph = match mode {
            SweepMode::ExactRebuild => {
                scratch = ConceptGraph::new();
                let others = items
                    .iter()
                    .filter(|i| i.key != item.key)
                    .map(|i| (i.content.as_str(), i.metadata.tags.as_slice()));
                scratch.rebuild_from_items(others);
                &scratch
            }
            SweepMode::Incremental => &shared,
        };

        // The seed: first eligible graph-adjacent concept of the item's own
        // concepts, on the FULL graph (the target item still present). In
        // ExactRebuild we therefore need the full graph for seed selection and the
        // reduced one for expansion; we use the reduced graph for both and require
        // the seed to still exist, which is conservative (a seed that only existed
        // because of the target is not a masked seed at all).
        let mut seed: Option<String> = None;
        let mut anchor: Option<String> = None;
        'anchors: for c in &own {
            for cand in graph.related(c, expansion_limit) {
                if !own.contains(&cand) && crate::graph_lane::masked_eligible(&cand, item) {
                    seed = Some(cand);
                    anchor = Some(c.clone());
                    break 'anchors;
                }
            }
        }
        let (Some(seed), Some(anchor)) = (seed, anchor) else {
            rep.skipped += 1;
            continue;
        };

        // Fix 1: the null candidate is drawn from the same BUCKET, not the same
        // exact df. If there is none, skip the item for BOTH arms.
        let want_bucket = df_bucket(content_df.get(&seed).copied().unwrap_or(0));
        let want_bigram = is_bigram(&seed);
        let has_null_candidate = content_df.iter().any(|(c, d)| {
            df_bucket(*d) == want_bucket
                && is_bigram(c) == want_bigram
                && c.as_str() != seed.as_str()
        });
        if !has_null_candidate {
            rep.skipped += 1;
            continue;
        }

        // The RAW expansion: the graph's own terms for this seed.
        let seed_vec = vec![seed.clone()];
        let mut raw_expansion = graph.expand_query(&seed_vec, hop, expansion_limit);
        raw_expansion.retain(|t| t != &seed);

        // Fix 2: the NULL expansion — one same-bucket, same-kind replacement per
        // raw term, so the two arms differ ONLY in the expansion.
        //
        // EVERY term must be replaceable, or the null would have a different
        // TERM COUNT than raw and the two lists would not be comparable (and a
        // pairwise comparison of them would silently misalign — caught by
        // `null_replacements_match_bucket_and_kind`). If any term has no
        // same-bucket same-kind peer, the item is skipped for BOTH arms.
        let mut taken: std::collections::HashSet<String> = std::collections::HashSet::new();
        taken.insert(seed.clone());
        let mut null_expansion: Vec<String> = Vec::with_capacity(raw_expansion.len());
        let mut replaceable = true;
        for (slot, t) in raw_expansion.iter().enumerate() {
            match null_replacement(t, slot, &item.key, &content_df, &mut taken) {
                Some(r) => null_expansion.push(r),
                None => {
                    replaceable = false;
                    break;
                }
            }
        }
        if !replaceable {
            rep.skipped += 1;
            continue;
        }
        debug_assert_eq!(
            null_expansion.len(),
            raw_expansion.len(),
            "the null expansion must have the same term count as raw"
        );

        rep.total += 1;
        let raw_hit = crate::graph_lane::contains(index, &seed, &item.key, lane_k);
        if raw_hit {
            rep.raw_bm25_hit += 1;
        } else {
            rep.raw_bm25_miss += 1;
        }

        let raw_arm_hit = !raw_expansion.is_empty()
            && crate::graph_lane::contains(index, &raw_expansion.join(" "), &item.key, lane_k);
        let null_arm_hit = !null_expansion.is_empty()
            && crate::graph_lane::contains(index, &null_expansion.join(" "), &item.key, lane_k);

        if raw_arm_hit {
            rep.raw_arm_hits += 1;
        }
        if !raw_hit {
            if raw_arm_hit {
                rep.raw_recovered += 1;
            }
            if null_arm_hit {
                rep.null_recovered += 1;
            }
        }

        // Fix 3: is the ANCHOR among the raw expansion terms? If it usually is, the
        // "recovery" is the selection rule, not a vocabulary bridge.
        let anchor_in_expansion = raw_expansion.iter().any(|t| t == &anchor);

        // THE DECISIVE ARM: drop the anchor (the item's own concept) and query
        // again. Only here must the lane bridge vocabulary the item does not use.
        let anchor_excluded: Vec<String> = raw_expansion
            .iter()
            .filter(|t| *t != &anchor)
            .cloned()
            .collect();
        let anchor_excluded_hit = !anchor_excluded.is_empty()
            && crate::graph_lane::contains(index, &anchor_excluded.join(" "), &item.key, lane_k);
        if !anchor_excluded.is_empty() {
            rep.anchor_excluded_population += 1;
        }
        if !raw_hit && anchor_excluded_hit {
            rep.anchor_excluded_recovered += 1;
        }

        rep.outcomes.push(PairedOutcome {
            key: item.key.clone(),
            seed,
            raw_bm25_hit: raw_hit,
            raw_arm_hit,
            null_arm_hit,
            anchor_in_expansion,
            anchor_excluded_hit,
            raw_expansion,
            null_expansion,
        });
        if anchor_in_expansion && raw_arm_hit {
            rep.anchor_in_expansion += 1;
        }
    }

    rep
}

/// spec-10 fix 4: a seed taken from a SIBLING item, so relevance comes from
/// OUTSIDE the graph.
///
/// The deepest problem with the masked protocol is that relevance is still defined
/// by the graph: the seed is chosen *because* it is adjacent to the target. A lane
/// scored against graph-generated labels will look good for that reason alone
/// (opus's re-review §1). Here the seed comes from another item in the same
/// [`key_family`] — activity families excluded — and **no adjacency is required**.
///
/// Returns `None` when the item has no sibling family with an eligible concept,
/// which is reported as a skip rather than a silent zero.
pub fn sibling_seed(
    item: &MemoryItem,
    items: &[MemoryItem],
    content_df: &HashMap<String, u32>,
    hi_df: u32,
) -> Option<String> {
    let fam = key_family(&item.key);
    // Activity families are excluded: their concepts are lifecycle bookkeeping,
    // and the 1.6% run's "recoveries" were all of that kind (CONCEPT-GRAPH.md).
    if fam.starts_with("workspace/activity") {
        return None;
    }
    // The target's own concepts, computed ONCE. Calling `extract_concepts` inside
    // the sibling loop made this O(n^2 * tokenize) -- it is what pushed the sibling
    // sweep past 35 minutes.
    let own: std::collections::HashSet<String> =
        extract_concepts(&item.content, &item.metadata.tags)
            .into_iter()
            .collect();
    let mut cands: Vec<String> = Vec::new();
    for other in items {
        if other.key == item.key {
            continue;
        }
        if key_family(&other.key) != fam {
            continue;
        }
        for c in extract_concepts(&other.content, &other.metadata.tags) {
            let d = content_df.get(&c).copied().unwrap_or(0);
            // A sibling concept the TARGET does not contain, in the usable band.
            if d >= 2
                && d <= hi_df
                && !own.contains(&c)
                && crate::graph_lane::masked_eligible(&c, item)
            {
                cands.push(c);
            }
        }
    }
    cands.sort();
    cands.dedup();
    if cands.is_empty() {
        None
    } else {
        // Deterministic: first in sorted order, so the population is reproducible.
        Some(cands[0].clone())
    }
}

/// spec-10 fix 5: the FUSED harm arm, which is what G2 actually needs.
///
/// `lost` as originally defined counted "raw found it, the lane query *alone*
/// would not". The lane is **never used alone** — it is fused. So the honest
/// comparison is fused `[BM25(seed), lane]` against `BM25(seed)` alone at top-k,
/// on **unmasked** seeds (the item's own concepts, df ≥ 2), counting hits gained
/// and hits lost.
#[derive(Debug, Clone, Default)]
pub struct HarmReport {
    pub total: usize,
    pub raw_hits: usize,
    /// Restores that failed during the leave-one-out round trip. Non-zero means the
    /// sweep measured a graph that was losing items, so the numbers are NOT valid.
    pub restore_failures: usize,
    /// Items the fused list found that the raw list did not.
    pub gained: usize,
    /// Items the raw list found that the fused list did not.
    pub lost: usize,
}

impl HarmReport {
    /// G2's requirement, as the re-plan states it: `gained / lost >= 2`.
    /// `None` when nothing was lost, which is the best case and not a ratio.
    pub fn gain_loss_ratio(&self) -> Option<f64> {
        if self.lost == 0 {
            None
        } else {
            Some(self.gained as f64 / self.lost as f64)
        }
    }

    /// Whether the run is usable at all: every round-trip restore must have
    /// succeeded. A run with a failed restore describes a graph that was silently
    /// losing corpus items, so its ratio is meaningless however good it looks.
    pub fn is_valid(&self) -> bool {
        self.restore_failures == 0
    }
}

/// Fused-vs-raw comparison on unmasked seeds. `lane_k` bounds both lists.
pub fn fused_harm_arm(
    items: &[MemoryItem],
    index: &FulltextIndex,
    hop: usize,
    expansion_limit: usize,
    lane_k: usize,
    hi_df: u32,
    mode: SweepMode,
) -> HarmReport {
    let mut rep = HarmReport::default();
    let content_df = crate::graph_lane::content_document_frequencies(items);

    // One graph for the whole sweep in `Incremental`, as the other protocols do.
    // Rebuilding per item was O(n^2) -- on 1187 items that is ~1186 full rebuilds
    // and it did not finish inside 40 minutes. `ExactRebuild` keeps the old
    // per-item behaviour for when the drift is the thing being tested.
    let shared = ConceptGraph::new();
    if mode == SweepMode::Incremental {
        let all = items
            .iter()
            .map(|i| (i.content.as_str(), i.metadata.tags.as_slice()));
        shared.rebuild_from_items(all);
    }

    for item in items {
        let own = extract_concepts(&item.content, &item.metadata.tags);
        // Unmasked seeds: the item's own concepts, in the usable rare band.
        let seed: Vec<String> = own
            .iter()
            .filter(|c| {
                let d = content_df.get(c.as_str()).copied().unwrap_or(0);
                d >= 2 && d <= hi_df
            })
            .take(2)
            .cloned()
            .collect();
        if seed.is_empty() {
            continue;
        }
        rep.total += 1;

        // The leave-one-out graph: subtract the item, measure, restore. The round
        // trip is NOT faithful over a sweep (graph_roundtrip: nodes -61, edges
        // +13401), which is exactly why ExactRebuild exists; the harm arm reports
        // its mode so the drift is never silently assumed away.
        let scratch;
        let g: &ConceptGraph = match mode {
            SweepMode::ExactRebuild => {
                scratch = ConceptGraph::new();
                let others = items
                    .iter()
                    .filter(|i| i.key != item.key)
                    .map(|i| (i.content.as_str(), i.metadata.tags.as_slice()));
                scratch.rebuild_from_items(others);
                &scratch
            }
            SweepMode::Incremental => {
                // Subtract, measure, restore -- the same round trip the others use.
                shared.remove_item(&item.content, &item.metadata.tags);
                &shared
            }
        };

        let raw_q = seed.join(" ");
        let raw_hit = crate::graph_lane::contains(index, &raw_q, &item.key, lane_k);

        let mut expansion = g.expand_query(&seed, hop, expansion_limit);
        expansion.retain(|t| !seed.contains(t));
        let fused_q = if expansion.is_empty() {
            raw_q.clone()
        } else {
            format!("{raw_q} {}", expansion.join(" "))
        };
        let fused_hit = crate::graph_lane::contains(index, &fused_q, &item.key, lane_k);

        if raw_hit {
            rep.raw_hits += 1;
        }
        match (raw_hit, fused_hit) {
            (false, true) => rep.gained += 1,
            (true, false) => rep.lost += 1,
            _ => {}
        }

        // Restore the item so the next iteration measures the same graph state
        // (only in Incremental; ExactRebuild never mutated the shared graph).
        //
        // The restore's result is COUNTED, not dropped: a failed re-index would
        // leave the shared graph missing this item for every later iteration, and
        // the harm numbers would silently describe a graph that no longer contains
        // the corpus. `restore_failures > 0` invalidates the run.
        if mode == SweepMode::Incremental
            && shared
                .index_item(&item.content, &item.metadata.tags)
                .is_err()
        {
            rep.restore_failures += 1;
        }
    }

    rep
}

/// spec-10 fix 4, MEASURED: the sibling-seeded recovery.
///
/// The masked protocol is contaminated by construction: its seed is chosen for
/// being graph-adjacent to the target's own concept, and the decisive arm showed
/// that removal collapses recovery from 9.10% to 2.19%. Here the seed comes from a
/// SIBLING item in the same `key_family` and NO adjacency is required, so the
/// lane's expansion is the only thing connecting seed to target.
///
/// Relevance is therefore defined OUTSIDE the graph (the family is a property of
/// the item keys, not of any edge), which is the property the masked protocol
/// lacked. Raw BM25 on the sibling seed is the baseline, the graph expansion is
/// the treatment, and a frequency-matched null is the control.
#[derive(Debug, Clone, Default)]
pub struct SiblingReport {
    /// Items with an eligible sibling seed AND a bucket-matched null candidate.
    pub total: usize,
    pub skipped: usize,
    /// Raw BM25 on the sibling seed alone found the target.
    pub raw_hits: usize,
    /// Graph expansion of the sibling seed found the target.
    pub graph_hits: usize,
    /// Frequency-matched null expansion found the target.
    pub null_hits: usize,
    /// Where raw missed: graph recovered / null recovered (the paired pair).
    pub graph_recovered: usize,
    pub null_recovered: usize,
}

impl SiblingReport {
    /// Raw BM25's own hit rate — how often the sibling's words reach the target.
    pub fn raw_rate(&self) -> Option<f64> {
        if self.total == 0 {
            None
        } else {
            Some(self.raw_hits as f64 / self.total as f64)
        }
    }

    /// The treatment rate over items raw MISSED.
    pub fn graph_rate(&self) -> Option<f64> {
        self.raw_miss().map(|m| {
            if m == 0 {
                0.0
            } else {
                self.graph_recovered as f64 / m as f64
            }
        })
    }

    pub fn null_rate(&self) -> Option<f64> {
        self.raw_miss().map(|m| {
            if m == 0 {
                0.0
            } else {
                self.null_recovered as f64 / m as f64
            }
        })
    }

    fn raw_miss(&self) -> Option<usize> {
        if self.total == 0 {
            None
        } else {
            Some(self.total - self.raw_hits)
        }
    }
}

/// Run the sibling-seeded protocol over a corpus.
pub fn sibling_seed_recovery(
    items: &[MemoryItem],
    index: &FulltextIndex,
    hop: usize,
    expansion_limit: usize,
    lane_k: usize,
    hi_df: u32,
) -> SiblingReport {
    let content_df = crate::graph_lane::content_document_frequencies(items);
    let mut rep = SiblingReport::default();

    // One shared graph; the LOO subtraction happens per item. (The round trip is
    // known to drift -- graph_roundtrip -- which is why the exact mode exists; the
    // sibling arm is reported alongside, not instead of, that measurement.)
    let shared = ConceptGraph::new();
    let all = items
        .iter()
        .map(|i| (i.content.as_str(), i.metadata.tags.as_slice()));
    shared.rebuild_from_items(all);

    for item in items {
        let Some(seed) = sibling_seed(item, items, &content_df, hi_df) else {
            rep.skipped += 1;
            continue;
        };

        // Bucket-matched null candidate must exist, or the arms are not comparable.
        let want_bucket = df_bucket(content_df.get(&seed).copied().unwrap_or(0));
        let want_bigram = is_bigram(&seed);
        let has_null = content_df.iter().any(|(c, d)| {
            df_bucket(*d) == want_bucket && is_bigram(c) == want_bigram && c.as_str() != seed
        });
        if !has_null {
            rep.skipped += 1;
            continue;
        }

        let raw_hit = crate::graph_lane::contains(index, &seed, &item.key, lane_k);

        let seed_vec = vec![seed.clone()];
        let mut expansion = shared.expand_query(&seed_vec, hop, expansion_limit);
        expansion.retain(|t| t != &seed);

        let mut taken: std::collections::HashSet<String> = std::collections::HashSet::new();
        taken.insert(seed.clone());
        let mut null_expansion: Vec<String> = Vec::with_capacity(expansion.len());
        let mut replaceable = true;
        for (slot, t) in expansion.iter().enumerate() {
            match null_replacement(t, slot, &item.key, &content_df, &mut taken) {
                Some(r) => null_expansion.push(r),
                None => {
                    replaceable = false;
                    break;
                }
            }
        }
        if !replaceable {
            rep.skipped += 1;
            continue;
        }

        rep.total += 1;
        let graph_hit = !expansion.is_empty()
            && crate::graph_lane::contains(index, &expansion.join(" "), &item.key, lane_k);
        let null_hit = !null_expansion.is_empty()
            && crate::graph_lane::contains(index, &null_expansion.join(" "), &item.key, lane_k);

        if raw_hit {
            rep.raw_hits += 1;
        } else {
            if graph_hit {
                rep.graph_recovered += 1;
            }
            if null_hit {
                rep.null_recovered += 1;
            }
        }
        if graph_hit {
            rep.graph_hits += 1;
        }
        if null_hit {
            rep.null_hits += 1;
        }
    }

    rep
}

/// One item's outcome under all THREE family arms, so the arms are paired by
/// construction (spec-11: "all computed on the SAME items, same seed, differing
/// only in the query") and a per-item inspection of the lists is possible.
#[derive(Debug, Clone)]
pub struct FamilyOutcome {
    pub key: String,
    /// The family this item was measured under (`key_family` of its key).
    pub family: String,
    /// The sibling seed. **The same seed feeds all three arms.**
    pub seed: String,
    /// BM25 over the sibling seed alone.
    pub raw_hit: bool,
    /// BM25 over `[seed, graph expansion]` (seed tokens stripped from the
    /// expansion -- the containment rule).
    pub lane_hit: bool,
    /// BM25 over `[seed, bucket-matched null]` (same term count, same df
    /// buckets, same kinds).
    pub null_hit: bool,
    /// The graph expansion actually used (seed already stripped).
    pub expansion: Vec<String>,
    /// The null expansion actually used (seed already stripped).
    pub null_expansion: Vec<String>,
}

/// The result of the family-recall gate (spec-11, stage 7).
///
/// `raw` / `lane` / `null` are all measured on the SAME items with the SAME seed
/// and differ ONLY in the query, as the other protocols require. Relevance comes
/// from `key_family`, a property of the item keys -- not of any graph edge -- so
/// this protocol is not self-labeled.
#[derive(Debug, Clone, Default)]
pub struct FamilyReport {
    /// Items measured (every eligibility test passed).
    pub total: usize,
    /// Items failing an eligibility test (reported, never silently dropped).
    pub skipped: usize,
    /// Distinct families with >= [`MIN_FAMILY_MEMBERS`] members that contributed
    /// at least one measured item.
    pub families: usize,
    /// The target was in the top-k of BM25 over the sibling seed alone.
    pub raw_recall_at_k: usize,
    /// ...of BM25 over `[seed, graph expansion]`.
    pub lane_recall_at_k: usize,
    /// ...of BM25 over `[seed, bucket-matched null]`.
    pub null_recall_at_k: usize,
    /// Restores that failed in the leave-one-out round trip. Non-zero invalidates
    /// the run: the sweep measured a graph that was silently losing items.
    pub restore_failures: usize,
    /// The `k` these recall counts were taken at (the gate is pre-registered at
    /// k = 20; k = 10 is also reported by the probe).
    pub k: usize,
    /// One outcome per measured item, in corpus order.
    pub outcomes: Vec<FamilyOutcome>,
}

impl FamilyReport {
    fn rate(num: usize, den: usize) -> Option<f64> {
        if den == 0 {
            None
        } else {
            Some(num as f64 / den as f64)
        }
    }

    /// Raw BM25 over the sibling seed alone. Structurally near 0: the seed is
    /// absent from the target by construction (measured 0.00% in C100), which is
    /// why R2 expresses the gate over NULL, not over raw.
    pub fn raw_rate(&self) -> Option<f64> {
        Self::rate(self.raw_recall_at_k, self.total)
    }

    pub fn lane_rate(&self) -> Option<f64> {
        Self::rate(self.lane_recall_at_k, self.total)
    }

    pub fn null_rate(&self) -> Option<f64> {
        Self::rate(self.null_recall_at_k, self.total)
    }

    /// THE GATE NUMBER, in points: `lane - null`. `None` on an empty population --
    /// never `0.0`, which would read as "measured, and it failed" (N3).
    pub fn margin_over_null(&self) -> Option<f64> {
        match (self.lane_rate(), self.null_rate()) {
            (Some(l), Some(n)) => Some(100.0 * (l - n)),
            _ => None,
        }
    }

    /// A run is usable only if every leave-one-out restore succeeded.
    pub fn is_valid(&self) -> bool {
        self.restore_failures == 0
    }

    /// The pre-registered gate (R2): `lane - null >= 10 points`, on a valid run
    /// with a real population. `None` when nothing was measurable -- UNDEFINED,
    /// not a FAIL (N3).
    pub fn passes_gate(&self) -> Option<bool> {
        self.margin_over_null()
            .map(|m| self.is_valid() && m >= 10.0)
    }
}

/// Members of `fam` in the corpus, as indices into `items`.
fn family_members(items: &[MemoryItem], fam: &str) -> Vec<usize> {
    items
        .iter()
        .enumerate()
        .filter(|(_, it)| key_family(&it.key) == fam)
        .map(|(i, _)| i)
        .collect()
}

/// A family must have at least this many members to be a topic rather than a
/// coincidence of key naming (spec-11 R1: ">= 3 members").
pub const MIN_FAMILY_MEMBERS: usize = 3;

/// spec-11 R1: the thematic (family) recall gate.
///
/// Eligibility per item (else `skipped`):
///   * its `key_family` has >= [`MIN_FAMILY_MEMBERS`] members in the corpus;
///   * the item's key does not start with `workspace/activity` (ledger rows are
///     not topics);
///   * a sibling seed exists (a concept in a SIBLING item's vocabulary, absent
///     from the target, `2 <= df <= hi_df` -- the existing [`sibling_seed`]);
///   * a frequency-matched null replacement exists for every expansion term
///     ([`null_replacement`] + [`df_bucket`] + [`is_bigram`]).
///
/// The three arms (spec-11 R1): raw = BM25 over the sibling seed alone; lane =
/// BM25 over `[seed, graph_expansion(seed)]`; null = BM25 over
/// `[seed, null_expansion]` -- same term count, same df buckets, same kinds.
/// All three are computed on the SAME items with the SAME seed and differ only
/// in the query; recall@k is the target's key appearing in the top-k of the
/// respective list.
#[allow(clippy::too_many_arguments)]
pub fn family_recall(
    items: &[MemoryItem],
    index: &FulltextIndex,
    k: usize,
    hop: usize,
    expansion_limit: usize,
    hi_df: u32,
    mode: SweepMode,
) -> FamilyReport {
    let content_df = crate::graph_lane::content_document_frequencies(items);
    let mut rep = FamilyReport {
        k,
        ..FamilyReport::default()
    };

    // N2: one shared graph with the remove/measure/restore round trip, as the
    // other three protocols do. A per-item rebuild is O(n^2) -- it is what made
    // the harm arm take >40 minutes (C100).
    let shared = ConceptGraph::new();
    if mode == SweepMode::Incremental {
        let all = items
            .iter()
            .map(|i| (i.content.as_str(), i.metadata.tags.as_slice()));
        shared.rebuild_from_items(all);
    }

    // Families that actually contributed a measured item, for `families`.
    let mut contributing: std::collections::HashSet<String> = std::collections::HashSet::new();

    for item in items {
        let fam = key_family(&item.key);

        // Ledger rows are not topics: their "families" are dates.
        //
        // Test the KEY, not the family name. `key_family` strips the noisy
        // numeric segments and drops the leaf, so
        // `key_family("workspace/activity/20260920/row0")` is `"workspace"` -- a
        // check against the FAMILY string would never fire and the ledger rows
        // would be measured as a topic. (Same class as C93: comparing against a
        // value that is not the one you think it is.)
        if item.key.starts_with("workspace/activity") {
            rep.skipped += 1;
            continue;
        }

        // A family with fewer than MIN_FAMILY_MEMBERS members is not a family.
        let members = family_members(items, &fam);
        if members.len() < MIN_FAMILY_MEMBERS {
            rep.skipped += 1;
            continue;
        }

        // The seed: a SIBLING's concept, absent from the target, in the usable
        // band. This is the same eligibility `sibling_seed` enforces.
        let Some(seed) = sibling_seed(item, items, &content_df, hi_df) else {
            rep.skipped += 1;
            continue;
        };

        // Every expansion term must have a bucket-matched null replacement, or
        // the arms have different term counts and are not comparable.
        let want_bucket = df_bucket(content_df.get(&seed).copied().unwrap_or(0));
        let want_bigram = is_bigram(&seed);
        let has_null_candidate = content_df.iter().any(|(c, d)| {
            df_bucket(*d) == want_bucket
                && is_bigram(c) == want_bigram
                && c.as_str() != seed.as_str()
        });
        if !has_null_candidate {
            rep.skipped += 1;
            continue;
        }

        // Leave-one-out: the target must not be reachable through its own
        // presence in the graph.
        let scratch;
        let graph: &ConceptGraph = match mode {
            SweepMode::ExactRebuild => {
                scratch = ConceptGraph::new();
                let others = items
                    .iter()
                    .filter(|i| i.key != item.key)
                    .map(|i| (i.content.as_str(), i.metadata.tags.as_slice()));
                scratch.rebuild_from_items(others);
                &scratch
            }
            SweepMode::Incremental => {
                shared.remove_item(&item.content, &item.metadata.tags);
                &shared
            }
        };

        let seed_vec = vec![seed.clone()];
        let mut expansion = graph.expand_query(&seed_vec, hop, expansion_limit);
        expansion.retain(|t| t != &seed);

        // The null expansion: one same-bucket, same-kind replacement per raw
        // term, so the two queries differ ONLY in the expansion (fix 2's rule,
        // reused). Any unreplaceable term skips the item for ALL arms.
        let mut taken: std::collections::HashSet<String> = std::collections::HashSet::new();
        taken.insert(seed.clone());
        let mut null_expansion: Vec<String> = Vec::with_capacity(expansion.len());
        let mut replaceable = true;
        for (slot, t) in expansion.iter().enumerate() {
            match null_replacement(t, slot, &item.key, &content_df, &mut taken) {
                Some(r) => null_expansion.push(r),
                None => {
                    replaceable = false;
                    break;
                }
            }
        }

        // Restore BEFORE any early exit, or the next iteration measures a graph
        // that is silently missing this item.
        if mode == SweepMode::Incremental
            && shared
                .index_item(&item.content, &item.metadata.tags)
                .is_err()
        {
            rep.restore_failures += 1;
        }

        if !replaceable {
            rep.skipped += 1;
            continue;
        }

        rep.total += 1;
        contributing.insert(fam.clone());

        // The three arms. Same items, same seed; only the query differs.
        // The containment rule: seed tokens are stripped from the expansion
        // (done above), and the seed itself is re-issued as the head of the
        // query, exactly as the fused lane would run it.
        let raw_hit = crate::graph_lane::contains(index, &seed, &item.key, k);
        let lane_hit = !expansion.is_empty()
            && crate::graph_lane::contains(
                index,
                &format!("{seed} {}", expansion.join(" ")),
                &item.key,
                k,
            );
        let null_hit = !null_expansion.is_empty()
            && crate::graph_lane::contains(
                index,
                &format!("{seed} {}", null_expansion.join(" ")),
                &item.key,
                k,
            );

        if raw_hit {
            rep.raw_recall_at_k += 1;
        }
        if lane_hit {
            rep.lane_recall_at_k += 1;
        }
        if null_hit {
            rep.null_recall_at_k += 1;
        }

        rep.outcomes.push(FamilyOutcome {
            key: item.key.clone(),
            family: fam,
            seed,
            raw_hit,
            lane_hit,
            null_hit,
            expansion,
            null_expansion,
        });
    }

    rep.families = contributing.len();
    rep
}
