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
