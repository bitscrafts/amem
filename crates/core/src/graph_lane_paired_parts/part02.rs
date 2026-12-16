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
