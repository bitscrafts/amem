pub async fn consolidate(
    store: &RedbStore,
    vector: &dyn VectorBackend,
    opts: &ConsolidateOptions,
    // spec-05 R6: the concept graph, when enabled. Used to (a) drop the
    // adjacency of items this pass archives (merge losers and decay evictions)
    // — which is C44, the drift that made the graph a record of items that no
    // longer exist — and (b) retire concepts that have become too common
    // (R5's inverse half). `None` when the graph is disabled, in which case
    // none of this is needed.
    graph: Option<&crate::graph::ConceptGraph>,
    #[cfg(feature = "llm")] enhancer: Option<&dyn crate::llm::validator::ConsolidationEnhancer>,
) -> Result<ConsolidationReport> {
    let mut report = ConsolidationReport::default();

    // Register C77: `RedbStore::archive_overwrite_count()` is a
    // process-lifetime counter, not a per-run one, so this run's own
    // contribution is the delta between a snapshot taken here (before any of
    // this run's `archive_item` calls, several lines below and in
    // `apply_plans`) and the value read again just before `report` is
    // returned.
    let archive_overwrites_before = store.archive_overwrite_count();

    // -------------------------------------------------------------------------
    // Corpus Snapshot: Load all live items ONCE and thread through all passes.
    //
    // This eliminates repeated full scans (list_all_keys + per-key get_item)
    // across Layers 1, 2, conflict scan, and decay loops.
    // -------------------------------------------------------------------------
    let all_keys = tokio::task::block_in_place(|| store.list_all_keys())?;
    let items_batch = tokio::task::block_in_place(|| store.get_items_batch(&all_keys))?;

    // Build the corpus snapshot: HashMap<key, MemoryItem>.
    //
    // Register C38 / spec-02 R5: items under the review-inbox topic
    // [`HOLD_TOPIC`] are NOT live knowledge, so they are excluded here, at
    // snapshot-build time — which is the single choke point every downstream
    // lane reads from. Excluding them here means hold items can never enter
    // the lint pass (C36 would re-flag them), either duplicate-merge lane,
    // the conflict scan (hold items would pair with each other, or with the
    // very items they describe), LLM validation, re-scoring, the decay/
    // archival pass or the type backfill. The inbox is read back through
    // `catalog` and `retrieve_by_tag` — NOT the search lanes: hold items are
    // written with `store.store_item`, so they carry no embedding, no fulltext
    // doc and no graph entry (spec-02 R5, opus re-review finding #5).
    //
    // Note: because this is a topic-wide exclusion, anything a user stores
    // under `amem-hold` by hand is also skipped by consolidation. That is the
    // intended reservation of the topic; it is deliberate, not accidental.
    let mut corpus: HashMap<String, MemoryItem> = HashMap::with_capacity(all_keys.len());
    for (key, item_opt) in all_keys.iter().zip(items_batch.iter()) {
        if let Some(item) = item_opt {
            if item.metadata.topic == HOLD_TOPIC {
                continue;
            }
            // spec-08 R12: a condensation is the terminal form of an evicted
            // body — never a consolidation input. Excluded at this same
            // choke point as HOLD_TOPIC so every downstream lane (lint,
            // merge lanes, conflict scan, re-scoring, type backfill, decay
            // archival) sees it skipped, not just the ones this spec
            // happened to touch directly.
            if crate::condense::is_condensation(item) {
                report.condensations_excluded += 1;
                continue;
            }
            corpus.insert(key.clone(), item.clone());
        }
    }

    // -------------------------------------------------------------------------
    // Step 0: Lint pass (read-only, detects quality issues).
    // -------------------------------------------------------------------------
    report.lint_issues = run_lint_pass(&corpus)?;

    // Precompute concepts for every item in the corpus (Layer 1 pass).
    // Concepts are extracted once per item, not O(n^2) times inside the pair loop.
    let mut concepts_by_key: HashMap<String, HashSet<String>> =
        HashMap::with_capacity(corpus.len());
    for (key, item) in &corpus {
        let concepts: HashSet<String> = extract_concepts(&item.content, &item.metadata.tags)
            .into_iter()
            .collect();
        concepts_by_key.insert(key.clone(), concepts);
    }

    // Precompute embeddings for Layer 2 (semantic cosine) pass, if available.
    // Embeddings are fetched once per item, not O(n^2) times inside the pair loop.
    #[cfg(feature = "fastembed-onnx")]
    let mut embeddings_by_key: HashMap<String, Option<Vec<f32>>> =
        HashMap::with_capacity(corpus.len());
    #[cfg(feature = "fastembed-onnx")]
    {
        for key in corpus.keys() {
            let emb = vector.get_embedding(key)?;
            embeddings_by_key.insert(key.clone(), emb);
        }
    }

    // Track which keys have been merged away in this pass (across all layers).
    let mut resolved = corpus.clone();

    // -------------------------------------------------------------------------
    // Step 1: Duplicate merge (lexical Jaccard as proxy for vector similarity).
    //
    // We use Jaccard similarity over extracted concepts as a proxy for the
    // `merge_similarity_threshold` since we have no embedder here. The default
    // threshold (0.95) means "nearly identical concepts". Callers may lower it.
    // -------------------------------------------------------------------------
    lexical_duplicate_merge(
        &mut resolved,
        &concepts_by_key,
        opts,
        store,
        vector,
        graph,
        &mut report,
    )?;

    // -------------------------------------------------------------------------
    // Step 1b: Layer 2 — Semantic cosine duplicate merge.
    //
    // For every pair of live items NOT already merged in Step 1, retrieve
    // their stored embeddings via `vector.get_embedding()` and compute
    // pairwise cosine similarity.  Pairs with cosine >= `cosine_merge_threshold`
    // are auto-merged (same merge logic as Layer 1).  Pairs with cosine in
    // `[cosine_llm_threshold, cosine_merge_threshold)` are collected as
    // ambiguous candidates for Layer 3 LLM validation.
    //
    // Guard: only runs when `fastembed-onnx` is compiled in, because the
    // embeddings stored in `HnswBackend::raw_embeddings` are populated by
    // real ONNX embed calls; mock embeddings in tests would produce spurious
    // merge decisions.
    // -------------------------------------------------------------------------
    #[cfg(feature = "fastembed-onnx")]
    let ambiguous_conflict_pairs: (Vec<(MemoryItem, MemoryItem)>, usize) = {
        use std::collections::BTreeSet;

        // Group by topic (same approach as Layer 1).
        let mut topics_to_keys_l2: HashMap<String, Vec<String>> = HashMap::new();
        for (key, item) in &resolved {
            topics_to_keys_l2
                .entry(item.metadata.topic.clone())
                .or_default()
                .push(key.clone());
        }

        // Track which keys have been merged away in this pass.
        let mut merged_away: BTreeSet<String> = BTreeSet::new();
        let mut ambiguous: Vec<(MemoryItem, MemoryItem)> = Vec::new();
        // Register C37: the cosine lane had no cap — pairwise cosine over a
        // growing store is O(n²) per scan and a ~355-pair candidate set once
        // starved the nightly pass (`llm_calls=301 vs candidates=26`). The
        // lexical lane has had MAX_CANDIDATES from the start; the cosine
        // lane now gets the same bound, with the overflow VISIBLE as
        // `conflict_candidates_overflow` instead of silent.
        let mut overflow: usize = 0;

        for keys_in_topic in topics_to_keys_l2.values() {
            let n = keys_in_topic.len();
            for i in 0..n {
                for j in (i + 1)..n {
                    let key_a = &keys_in_topic[i];
                    let key_b = &keys_in_topic[j];

                    // Skip if either was already merged away in this pass.
                    if merged_away.contains(key_a.as_str()) || merged_away.contains(key_b.as_str())
                    {
                        continue;
                    }

                    // Use precomputed embeddings (fetched once at the start).
                    let emb_a = match embeddings_by_key.get(key_a).and_then(|opt| opt.as_ref()) {
                        Some(e) => e,
                        None => continue,
                    };
                    let emb_b = match embeddings_by_key.get(key_b).and_then(|opt| opt.as_ref()) {
                        Some(e) => e,
                        None => continue,
                    };

                    if emb_a.len() != emb_b.len() {
                        continue;
                    }

                    let cos = cosine_similarity(emb_a, emb_b) as f64;

                    if cos >= opts.cosine_merge_threshold {
                        // Auto-merge (same logic as Layer 1).
                        let item_a = match resolved.get(key_a) {
                            Some(v) => v.clone(),
                            None => continue,
                        };
                        let item_b = match resolved.get(key_b) {
                            Some(v) => v.clone(),
                            None => continue,
                        };

                        // spec-07 R12: never merge a synthesis into its own
                        // source — that would union away its citations, or
                        // absorb/archive the source it rests on.
                        if crate::synthesis::is_citation_pair(&item_a, &item_b) {
                            report.synthesis_merge_guarded += 1;
                            continue;
                        }

                        // spec-03 (opus re-review #3): a pinned item must never
                        // LOSE a merge — `pinned` otherwise only guarded decay.
                        let (winner, loser) = if merge_winner_is_a(&item_a, &item_b) {
                            (item_a, item_b)
                        } else {
                            (item_b, item_a)
                        };
                        let loser_key = loser.key.clone();

                        let mut merged_related = winner.metadata.related_topics.clone();
                        merged_related.extend(loser.metadata.related_topics.iter().cloned());
                        merged_related.sort();
                        merged_related.dedup();

                        let mut merged_tags = winner.metadata.tags.clone();
                        merged_tags.extend(loser.metadata.tags.iter().cloned());
                        merged_tags.sort();
                        merged_tags.dedup();

                        let merged_scope =
                            more_permissive_scope(&winner.metadata.scope, &loser.metadata.scope);
                        let merged_timestamp =
                            winner.metadata.timestamp.max(loser.metadata.timestamp);
                        let merged_importance =
                            winner.metadata.importance.max(loser.metadata.importance);

                        let merged_metadata = Metadata {
                            topic: winner.metadata.topic.clone(),
                            related_topics: merged_related,
                            tags: merged_tags,
                            scope: merged_scope,
                            timestamp: merged_timestamp,
                            importance: merged_importance,
                        };
                        let merged_item = MemoryItem {
                            key: winner.key.clone(),
                            content: winner.content.clone(),
                            metadata: merged_metadata,
                        };

                        // DEF-032e CAS on the winner's snapshot timestamp; stale -> skip the merge.
                        let written = tokio::task::block_in_place(|| {
                            store.store_item_if_timestamp(&merged_item, winner.metadata.timestamp)
                        })?;
                        if !written {
                            tracing::warn!(key = %winner.key, "consolidation: stale snapshot — semantic merge skipped");
                            report.skipped_stale_snapshot += 1;
                            continue;
                        }
                        // spec-05 R6 / C44: drop the loser from the graph before
                        // it is archived (content still available here).
                        if let Some(g) = graph
                            && !crate::telemetry::is_telemetry_key(&loser_key)
                        {
                            g.remove_item(&loser.content, &loser.metadata.tags);
                        }
                        tokio::task::block_in_place(|| store.archive_item(&loser_key))?;
                        vector.remove(&loser_key)?;

                        resolved.insert(winner.key.clone(), merged_item);
                        resolved.remove(&loser_key);
                        merged_away.insert(loser_key);

                        report.semantic_duplicates_merged += 1;
                        report.memories_archived += 1;
                        // Register C71: same fix as the Layer 1 lexical
                        // merge above — this `store_item` has no embedder
                        // either.
                        report.merged_keys.push(winner.key.clone());
                    } else if cos >= opts.cosine_llm_threshold {
                        // Ambiguous pair — queue for optional LLM validation,
                        // bounded by MAX_CANDIDATES like the lexical lane
                        // (register C37). Overflow is counted, never silent.
                        if ambiguous.len() < crate::conflict::MAX_CANDIDATES {
                            if let (Some(a), Some(b)) = (resolved.get(key_a), resolved.get(key_b)) {
                                ambiguous.push((a.clone(), b.clone()));
                            }
                        } else {
                            overflow += 1;
                        }
                    }
                }
            }
        }
        (ambiguous, overflow)
    };

    // When `fastembed-onnx` is absent, produce an empty candidates list so
    // the LLM enhancer call below compiles cleanly.
    #[cfg(not(feature = "fastembed-onnx"))]
    let ambiguous_conflict_pairs: Vec<(MemoryItem, MemoryItem)> = Vec::new();
    #[cfg(not(feature = "fastembed-onnx"))]
    let cosine_overflow: usize = 0;
    #[cfg(feature = "fastembed-onnx")]
    let (ambiguous_conflict_pairs, cosine_overflow) = ambiguous_conflict_pairs;
    report.conflict_candidates_overflow = cosine_overflow;

    // -------------------------------------------------------------------------
    // Step 2: Conflict detection — group live items by topic, scan pairs.
    //         Then optionally validate candidates with Layer 3 LLM enhancer.
    // -------------------------------------------------------------------------
    #[cfg(feature = "llm")]
    detect_and_validate_conflicts(
        &resolved,
        ambiguous_conflict_pairs,
        enhancer,
        store,
        &mut report,
    )
    .await?;
    #[cfg(not(feature = "llm"))]
    detect_and_validate_conflicts(&resolved, ambiguous_conflict_pairs, &store, &mut report).await?;

    // -------------------------------------------------------------------------
    // Step 2d: Importance re-scoring (opt-in via `opts.rescore_importance`).
    //
    // Raises — never lowers — the importance of live items whose concepts
    // recur across other live items. This pass makes ZERO LLM calls (N2):
    // it never receives, constructs, or calls the LLM enhancer; it is a
    // pure computation plus plain store writes. Store write errors fail
    // loudly (`?`), never silently.
    // -------------------------------------------------------------------------
    if opts.rescore_importance {
        let rescored = rescored_importances(&resolved, &concepts_by_key);
        persist_rescored(store, &mut resolved, rescored, &mut report)?;
    }

    // -------------------------------------------------------------------------
    // Step 2e: Type-inference backfill (opt-in via `opts.infer_types`).
    //
    // Research doc #2 S1 / register C36: the lint pass has re-flagged the
    // same ~750 `MissingType` issues every night because nothing ever
    // WRITES a type. This pass appends a conservatively inferred
    // `type:*` tag to untyped live items and re-stores them (TAG_INDEX
    // refreshed by `store_item`). ZERO LLM calls: pure rules over the
    // item's own key path + tags, conservative — undercounts, never
    // mislabels. Runs BEFORE the lint report is final only in the sense
    // that it changes subsequent passes; `lint_issues` for this run are
    // the ones computed at Step 0 (the pre-backfill snapshot), so the
    // next run is the one that shows the reduced count.
    // -------------------------------------------------------------------------
    if opts.infer_types {
        persist_inferred_types(store, &mut resolved, &mut report)?;
    }

    // -------------------------------------------------------------------------
    // Step 3: Decay-based archival.
    // -------------------------------------------------------------------------
    {
        // spec-06 R10: one batch usage read over the corpus, same input pair
        // (`search::decay_inputs`) the ranking site uses — R11 flushes
        // pending deltas before this function is even called, so a read
        // from the current commit window is visible here. Unlike the query
        // path (memory.rs, log-and-fall-back-to-None), a read error here
        // fails LOUDLY (`?`): a silent None fallback would archive an item
        // usage should have saved (see docs/ops/KNOWLEDGE-PRESERVATION.md).
        let resolved_keys: Vec<String> = resolved.keys().cloned().collect();

        let usage_batch = tokio::task::block_in_place(|| store.read_usage_batch(&resolved_keys))?;
        let usage_by_key: HashMap<&str, Option<&UsageRecord>> = resolved_keys
            .iter()
            .map(String::as_str)
            .zip(usage_batch.iter().map(Option::as_ref))
            .collect();
        let now = Utc::now();

        // F03f: bound how much of the live set decay may archive in one run.
        let decay_budget = if opts.max_decay_archive_fraction > 0.0 {
            ((resolved.len() as f64) * opts.max_decay_archive_fraction)
                .floor()
                .max(1.0) as usize
        } else {
            usize::MAX
        };
        let mut decay_archived = 0usize;

        // Use the corpus snapshot from earlier (no re-scan needed).
        for item in resolved.values() {
            // spec-03 part 2 R4: the half-life is per-kind (type: ladder), not
            // one global constant; untagged items still get opts.half_life_days.
            // spec-06 R10: the clock and half-life both fold in usage; unlike
            // ranking, archival applies NO query_decay_floor (only the
            // inputs are shared — see search::decay_inputs's doc comment).
            let usage_opt = usage_by_key.get(item.key.as_str()).copied().flatten();
            let (touched, h_eff) =
                crate::search::decay_inputs(item, usage_opt, opts.half_life_days, now);
            let decay_multiplier = temporal_decay_multiplier(touched, h_eff);
            let decayed_importance = item.metadata.importance as f64 * decay_multiplier;
            if decayed_importance < opts.decay_floor {
                // spec-03 part 1 R1/R3: a pinned item is spared archival. The
                // counter increments HERE — only for an item that WOULD have
                // been archived — not for every pinned item in the store.
                if item.metadata.tags.iter().any(|t| t == "pinned") {
                    report.memories_pinned_skipped += 1;
                    continue;
                }
                if decay_archived >= decay_budget {
                    tracing::warn!(
                        budget = decay_budget,
                        fraction = opts.max_decay_archive_fraction,
                        archived = decay_archived,
                        "consolidate: decay archive cap reached — remaining eligible items are left live"
                    );
                    break;
                }
                // DEF-032e: archive only if the live timestamp still matches this snapshot.
                let archived = tokio::task::block_in_place(|| {
                    store.archive_item_if_timestamp(&item.key, item.metadata.timestamp)
                })?;
                if !archived {
                    tracing::warn!(key = %item.key, "consolidation: stale snapshot — decay archive skipped");
                    report.skipped_stale_snapshot += 1;
                    continue;
                }
                // spec-05 R6 / C44: an item archived by decay must leave the
                // graph too — `item` is in scope here, so this is free.
                if let Some(g) = graph
                    && !crate::telemetry::is_telemetry_key(&item.key)
                {
                    g.remove_item(&item.content, &item.metadata.tags);
                }
                // Remove from vector index (best-effort; ignore errors for missing entries).
                let _ = vector.remove(&item.key);
                report.memories_archived += 1;
                decay_archived += 1;
            }
        }
    }

    // -------------------------------------------------------------------------
    // Step 4: Grace-period eviction.
    //
    // spec-08 R10: this free function no longer sweeps. It has no embedder,
    // so it cannot build or write a condensation (`store_insight` requires
    // one) — hard deletion is only reachable through
    // `AgentMemory::run_eviction`, which condenses each body, proves the
    // condensation durable in both redb and the fulltext index, and only
    // then deletes. `AgentMemory::consolidate` calls it right after this
    // function returns, only when `opts.evict_archived` is set.
    // -------------------------------------------------------------------------

    finalize_consolidate(vector, store, &mut report, archive_overwrites_before)?;
    Ok(report)
}
