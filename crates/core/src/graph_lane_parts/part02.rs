/// spec-09 R4: a leave-one-out measurement whose query concept is absent from
/// the target item, rather than drawn from the item's own content.
///
/// ## Why this exists
///
/// [`leave_one_out_recovery_seeded`] queries an item with ITS OWN rare
/// concepts. That is not a vocabulary mismatch — and `ContentConcepts`
/// specifically picks the item's RAREST concepts (`df == 1` on this corpus),
/// which cannot survive their OWN leave-one-out subtraction: `remove_item`
/// drives a `df == 1` concept's edges to 0, `prune_orphans` deletes the node,
/// and `related()` on a missing node returns `[]` regardless of scoring (see
/// the module doc comment, "Why leave-one-out at all", and
/// [`LooReport::seeds_with_df1`]). This protocol instead picks a "masked
/// seed": a concept the item does NOT contain (absent from its key, tags AND
/// content — [`masked_eligible`]) that is graph-adjacent to a concept the
/// item DOES contain. Because the target item never contributed to the masked
/// seed's own document frequency or edges, leave-one-out subtraction of the
/// target item structurally CANNOT delete the masked seed's node — closing
/// Defect 1 by construction rather than by luck.
///
/// ## Arms (R5) and the harm arm (R6)
///
/// See [`Arm`] for `Raw`/`Null`. `LooReport::gained` restates `recovered` at
/// the arm level (the lane found something raw missed); `LooReport::lost`
/// counts items raw found that the lane query, used ALONE, would have missed
/// — the regression external evidence (arXiv:2608.28978, specific-turn recall
/// 0.911 -> 0.607) says dominates query-expansion failure.
pub fn masked_seed_recovery(
    items: &[MemoryItem],
    index: &FulltextIndex,
    hop: usize,
    expansion_limit: usize,
    lane_k: usize,
    arm: Arm,
) -> LooReport {
    let content_df = content_document_frequencies(items);
    let mut rep = LooReport::default();

    // ONE graph for the whole sweep, exactly as `leave_one_out_recovery_seeded`
    // does: each item is subtracted and restored, never left out permanently.
    let graph = ConceptGraph::new();
    {
        let all = items
            .iter()
            .map(|i| (i.content.as_str(), i.metadata.tags.as_slice()));
        graph.rebuild_from_items(all);
    }

    for item in items {
        let own_concepts = crate::graph::extract_concepts(&item.content, &item.metadata.tags);
        if own_concepts.is_empty() {
            rep.skipped += 1;
            continue;
        }

        // Find the masked seed on the FULL graph (target item still
        // present): the first eligible graph-adjacent concept of any of the
        // item's own concepts. Deterministic given a fixed graph and a fixed
        // (first-appearance-ordered) `own_concepts` — `related()` itself is
        // ordered by descending edge weight.
        let mut anchor_pick: Option<String> = None;
        'anchors: for c in &own_concepts {
            for cand in graph.related(c, expansion_limit) {
                if !own_concepts.contains(&cand) && masked_eligible(&cand, item) {
                    anchor_pick = Some(cand);
                    break 'anchors;
                }
            }
        }
        let Some(anchor_pick) = anchor_pick else {
            // No eligible associate exists for this item at all — neither arm
            // has a population to measure. Reported as skipped, never as a
            // clean zero (see the error-handling expectations in the spec).
            rep.skipped += 1;
            continue;
        };

        let masked_seed = match arm {
            Arm::Raw => anchor_pick.clone(),
            Arm::Null => {
                // R5: frequency-matched — same item-df bucket as the term
                // being replaced, chosen deterministically (never RNG).
                let target_df = content_df.get(&anchor_pick).copied().unwrap_or(0);
                let mut candidates: Vec<&String> = content_df
                    .iter()
                    .filter(|(c, d)| {
                        **d == target_df
                            && c.as_str() != anchor_pick
                            && !own_concepts.contains(c)
                            && masked_eligible(c, item)
                    })
                    .map(|(c, _)| c)
                    .collect();
                candidates.sort();
                if candidates.is_empty() {
                    rep.skipped += 1;
                    continue;
                }
                let idx = deterministic_index(&item.key, candidates.len());
                candidates[idx].clone()
            }
        };

        rep.total += 1;
        rep.seeds_chosen += 1;
        if content_df.get(&masked_seed).copied().unwrap_or(0) == 1 {
            rep.seeds_with_df1 += 1;
        }

        // 1. Raw BM25 over the masked seed alone — the "user typed this
        //    word" baseline. Expected to miss almost always, since
        //    `masked_eligible` ensures the word is absent from the item; we
        //    still measure rather than assume, because BM25 tokenization
        //    could in principle disagree with our substring check.
        let raw_hit = contains(index, &masked_seed, &item.key, lane_k);

        // 2. Leave-one-out: subtract the target item, measure, restore. Same
        //    round trip `a_loo_round_trip_restores_the_graph` pins.
        graph.remove_item(&item.content, &item.metadata.tags);
        let seed_vec = vec![masked_seed.clone()];
        let mut expansion = graph.expand_query(&seed_vec, hop, expansion_limit);
        expansion.retain(|t| t != &masked_seed);
        let _ = graph.index_item(&item.content, &item.metadata.tags);

        if expansion.is_empty() {
            rep.items_with_empty_expansion += 1;
        }

        // 3. Did BM25 over the EXPANSION TERMS ALONE find it?
        let lane_query = expansion.join(" ");
        let lane_hit = !expansion.is_empty() && contains(index, &lane_query, &item.key, lane_k);

        let own: HashSet<&str> = item.content.split_whitespace().collect();
        let circular = expansion
            .iter()
            .filter(|t| own.contains(t.as_str()))
            .count();

        if raw_hit {
            rep.raw_bm25_hit += 1;
            // spec-09 R6 harm arm: raw found it, but the lane query ALONE would
            // not have — replacing the raw query with the lane costs this hit.
            //
            // NOTE for the MASKED protocol (`masked_seed_recovery`): there,
            // `masked_eligible` guarantees the seed is absent from the item, so
            // `raw_hit` is structurally always false and `lost` can never fire.
            // That vacuity is measured and asserted by
            // `the_masked_arm_cannot_observe_the_harm_it_reports_zero` in
            // `tests/integration_graph_lane.rs`. `lost` is only meaningful in
            // THIS protocol, where the query IS the item's own vocabulary.
            if !lane_hit {
                rep.lost += 1;
            }
        } else {
            rep.raw_bm25_miss += 1;
            if lane_hit {
                rep.recovered += 1;
                rep.gained += 1;
            }
        }
        rep.circular_terms += circular;
        rep.expansion_terms += expansion.len();

        rep.results.push(LooResult {
            key: item.key.clone(),
            seed_terms: seed_vec,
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
pub(crate) fn content_document_frequencies(items: &[MemoryItem]) -> HashMap<String, u32> {
    let mut df: HashMap<String, u32> = HashMap::new();
    for item in items {
        for concept in crate::graph::extract_concepts(&item.content, &item.metadata.tags) {
            *df.entry(concept).or_insert(0) += 1;
        }
    }
    df
}

pub(crate) fn contains(index: &FulltextIndex, query: &str, key: &str, k: usize) -> bool {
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
    // spec-09 R3: make Defect 1 (the harness measuring its own leave-one-out
    // step) visible in the report instead of silently producing zero
    // expansion. See the module doc comment's "Why leave-one-out at all".
    s.push_str(&format!(
        "  seeds chosen   : {} (df=1: {} = {:.1}%)\n",
        rep.seeds_chosen,
        rep.seeds_with_df1,
        100.0 * rep.seeds_with_df1 as f64 / rep.seeds_chosen.max(1) as f64
    ));
    s.push_str(&format!(
        "  empty expansion: {} of {} items\n",
        rep.items_with_empty_expansion, rep.total
    ));
    if rep.gained > 0 || rep.lost > 0 {
        s.push_str(&format!(
            "  harm arm       : gained {} / lost {} (lane query vs raw query)\n",
            rep.gained, rep.lost
        ));
    }
    s
}
