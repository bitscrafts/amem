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
    reset_consolidate_cancel();
    let pass_started = std::time::Instant::now();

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
    let t_lint = std::time::Instant::now();
    report.lint_issues = run_lint_pass(&corpus)?;
    if record_step(&mut report, "lint", t_lint) {
        report.total_elapsed_s = pass_started.elapsed().as_secs_f64();
        return Ok(report);
    }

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
    let t_lexical = std::time::Instant::now();
    lexical_duplicate_merge(
        &mut resolved,
        &concepts_by_key,
        opts,
        store,
        vector,
        graph,
        &mut report,
    )?;
    if record_step(&mut report, "lexical", t_lexical) {
        report.total_elapsed_s = pass_started.elapsed().as_secs_f64();
        return Ok(report);
    }


    let t_cosine = std::time::Instant::now();
    #[cfg(feature = "fastembed-onnx")]
    let (ambiguous_conflict_pairs, cosine_overflow) = cosine_duplicate_merge(
        &mut resolved,
        &embeddings_by_key,
        opts,
        store,
        vector,
        graph,
        &mut report,
    )?;
    #[cfg(not(feature = "fastembed-onnx"))]
    let (ambiguous_conflict_pairs, cosine_overflow) =
        cosine_duplicate_merge(&mut resolved, opts, store, vector, graph, &mut report)?;
    report.conflict_candidates_overflow = cosine_overflow;
    if record_step(&mut report, "cosine", t_cosine) {
        report.total_elapsed_s = pass_started.elapsed().as_secs_f64();
        return Ok(report);
    }

    // -------------------------------------------------------------------------
    // Step 2: Conflict detection — group live items by topic, scan pairs.
    //         Then optionally validate candidates with Layer 3 LLM enhancer.
    // -------------------------------------------------------------------------
    let t_conflict = std::time::Instant::now();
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
    if record_step(&mut report, "conflict", t_conflict) {
        report.total_elapsed_s = pass_started.elapsed().as_secs_f64();
        return Ok(report);
    }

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
    let t_decay = std::time::Instant::now();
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

    record_step(&mut report, "decay", t_decay);

    let t_evict = std::time::Instant::now();
    finalize_consolidate(vector, store, &mut report, archive_overwrites_before)?;
    record_step(&mut report, "evict", t_evict);
    report.total_elapsed_s = pass_started.elapsed().as_secs_f64();
    tracing::info!("consolidate: done total_elapsed_s={:.3}", report.total_elapsed_s);
    Ok(report)
}
