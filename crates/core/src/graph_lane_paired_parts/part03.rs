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
