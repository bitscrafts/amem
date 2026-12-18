impl AgentMemory {

    /// Semantic search with optional type filter. Over-fetches k*4 results
    /// from retrieve_semantic, then post-filters by type tag if specified,
    /// truncating to k.
    /// Search with an optional type filter. The topic `_all` (DEF-047, Opus context-quality
    /// review 2026-12-17) disables the topic visibility filter: every live item is a candidate,
    /// so topic-scoped knowledge (e.g. `hermes/*`, `amem/*`) is reachable from a caller that
    /// does not know which topic holds it. Any other value keeps the exact-topic/global/shared
    /// visibility rule.
    pub async fn search_with_type(
        &self,
        query: &str,
        topic: &str,
        k: usize,
        type_filter: Option<String>,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        self.search_with_type_with(query, topic, k, type_filter, false).await
    }

    /// Same as [`search_with_type`] with an explicit telemetry switch (DEF-053); default false.
    pub async fn search_with_type_with(
        &self,
        query: &str,
        topic: &str,
        k: usize,
        type_filter: Option<String>,
        include_telemetry: bool,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        let topic_filter = if topic == "_all" { None } else { Some(topic) };
        match type_filter {
            None => {
                // No filter: return semantic results as-is
                self.retrieve_semantic_with(topic_filter, query, k, include_telemetry).await
            }
            Some(type_val) => {
                // Over-fetch to account for filtering
                let over_fetch = k.saturating_mul(4);
                let results = self
                    .retrieve_semantic_with(topic_filter, query, over_fetch, include_telemetry)
                    .await?;

                // Post-filter by type tag
                let type_tag = crate::types::type_tag(&type_val);
                let filtered: Vec<(MemoryItem, f64)> = results
                    .into_iter()
                    .filter(|(item, _)| item.metadata.tags.contains(&type_tag))
                    .take(k)
                    .collect();

                Ok(filtered)
            }
        }
    }

    pub async fn consolidate(&self, opts: ConsolidateOptions) -> Result<ConsolidationReport> {
        // Build the optional LLM enhancer.
        //
        // Priority order:
        //   1. `opts.disable_llm == true` → no enhancer (fast path, no LLM).
        //   2. `opts.llm_config` (per-request override) → construct enhancer.
        //   3. `self.llm_config` (startup file) → construct enhancer.
        //   4. Neither → no enhancer.
        //
        // Every branch announces which one was taken. Without this, "the LLM
        // was never configured" and "the LLM ran and found nothing" are
        // indistinguishable in the report — a plan-application counter of 0
        // looks the same either way.
        #[cfg(feature = "llm")]
        let enhancer_opt: Option<crate::llm::validator::LlmEnhancer> = if opts.disable_llm {
            tracing::info!("consolidation: LLM enhancer disabled by request (disable_llm)");
            None
        } else {
            let chosen = opts.llm_config.as_ref().or(self.llm_config.as_ref());
            match chosen {
                None => {
                    tracing::info!(
                        "consolidation: no LLM configured (no request override and no \
                         llm-config.json in the data dir) — Layer 3 validation and plan \
                         application will not run"
                    );
                    None
                }
                Some(cfg) => {
                    // Log identity, never the credential.
                    let summary = cfg.redacted_summary();
                    match crate::llm::validator::LlmEnhancer::new(cfg.clone()) {
                        Ok(e) => {
                            tracing::info!("consolidation: LLM enhancer active ({summary})");
                            Some(e)
                        }
                        Err(e) => {
                            tracing::warn!(
                                "consolidation: LLM enhancer init FAILED ({summary}): {e} — \
                                 Layer 3 validation and plan application will not run"
                            );
                            None
                        }
                    }
                }
            }
        };

        // DEF-052: install the pass budget on the enhancer before any LLM work starts.
        #[cfg(feature = "llm")]
        if let Some(e) = &enhancer_opt {
            e.set_budget(opts.llm_max_calls, opts.llm_deadline_secs);
        }

        // spec-07 R15: `opts.synthesise` without a usable LLM enhancer is a
        // config error, returned BEFORE any step runs (no flush, no free-fn
        // call) — so a caller that hits this sees the store completely
        // unchanged, not a partial consolidation plus a rejected synthesis
        // pass. "Usable" covers all three ways there can be no enhancer:
        // none configured, init failed, or `disable_llm` — `enhancer_opt`
        // above already collapses those three into `None`.
        if opts.synthesise {
            #[cfg(feature = "llm")]
            if enhancer_opt.is_none() {
                return Err(crate::error::Error::InvalidConfig(
                    "synthesise: true requires a usable LLM enhancer (none configured, \
                     init failed, or disable_llm was set)"
                        .to_string(),
                ));
            }
            #[cfg(not(feature = "llm"))]
            return Err(crate::error::Error::InvalidConfig(
                "synthesise: true requires the llm feature, which is not compiled into this \
                 build"
                    .to_string(),
            ));
        }

        // spec-06 R11: flush pending usage deltas BEFORE delegating. Without
        // this, a read recorded earlier in the current commit window (not
        // yet written to the USAGE table) would be invisible to Step 3's
        // batch usage read, and a just-read item could be archived anyway.
        flush_usage_deltas(&self.store, &self.usage_deltas)?;

        // Steps 1-4: delegate to the free function.
        let mut report = crate::consolidate::consolidate(
            &self.store,
            self.vector.as_ref(),
            &opts,
            // spec-05 R6: pass the graph so this pass can drop the adjacency of
            // items it archives (C44) and retire newly-common concepts (R5).
            if self.graph_enabled {
                Some(self.graph.as_ref())
            } else {
                None
            },
            #[cfg(feature = "llm")]
            enhancer_opt
                .as_ref()
                .map(|e| e as &dyn crate::llm::validator::ConsolidationEnhancer),
        )
        .await?;

        // DEF-052: budget counters from the enhancement pass (Steps 1-4).
        #[cfg(feature = "llm")]
        if let Some(e) = &enhancer_opt {
            report.llm_budget_skipped = e.skipped_llm_calls();
            report.llm_deadline_hit = e.deadline_hit();
        }

        // Register C68: `crate::consolidate::apply_merge` has no embedder,
        // so an LLM `merge` plan rewrote the canonical key's `redb` record
        // only — the vector index, the BM25 document, and the graph node
        // still reflected the pre-merge content, so the merged item was
        // permanently unreachable by its new wording. Re-index every key
        // `apply_plans` reported as merged, here, where `self.embedder`
        // exists — the same fix spec-07 (G6) applied to synthesis writes.
        // Never `let _ =`: a failed re-index is counted and logged.
        let merged_keys = report.merged_keys.clone();
        for key in merged_keys {
            let item = match tokio::task::block_in_place(|| self.store.get_item(&key))? {
                Some(item) => item,
                None => {
                    report.merges_reindex_failed += 1;
                    tracing::warn!(
                        key = %key,
                        "consolidation: merged key vanished before re-index"
                    );
                    continue;
                }
            };
            match self
                .store_insight(&key, &item.content, item.metadata.clone())
                .await
            {
                Ok(()) => report.merges_reindexed += 1,
                Err(e) => {
                    report.merges_reindex_failed += 1;
                    tracing::warn!(
                        key = %key, reason = %e,
                        "consolidation: merge re-index failed"
                    );
                }
            }
        }

        // Register C71: `tag_conflict_pair` and `persist_inferred_types` hit
        // the exact same gap as C68 above, for a tag-only rewrite instead of
        // a content merge — `store_item` has no embedder, so the fulltext
        // `key_terms` field (which indexes tags) goes stale even though
        // `TAG_INDEX` (and so `retrieve_by_tag`) is fine. Tracked separately
        // from `merged_keys`/`merges_reindexed` because these are re-tags,
        // not merges — folding them in would make `merges_reindexed` lie
        // about how many merges actually happened.
        let stale_tag_keys = report.stale_tag_keys.clone();
        for key in stale_tag_keys {
            let item = match tokio::task::block_in_place(|| self.store.get_item(&key))? {
                Some(item) => item,
                None => {
                    report.stale_tag_reindex_failed += 1;
                    tracing::warn!(
                        key = %key,
                        "consolidation: retagged key vanished before re-index"
                    );
                    continue;
                }
            };
            match self
                .store_insight(&key, &item.content, item.metadata.clone())
                .await
            {
                Ok(()) => report.stale_tag_reindexed += 1,
                Err(e) => {
                    report.stale_tag_reindex_failed += 1;
                    tracing::warn!(
                        key = %key, reason = %e,
                        "consolidation: tag re-index failed"
                    );
                }
            }
        }

        // spec-08 R10: the only path that permanently deletes. Runs after
        // the C68/C71 re-index passes above (so eviction's liveness checks
        // see post-merge state) and before synthesis (R12 excludes
        // condensations from synthesis clusters regardless of ordering, but
        // running eviction first means a freshly-written condensation is
        // never itself a synthesis candidate this same pass). Off by
        // default (`opts.evict_archived == false`): `eviction` stays
        // `EvictionReport::default()` and `memories_hard_deleted` stays 0.
        if opts.evict_archived {
            match self.run_eviction(opts.archive_grace_days).await {
                Ok(eviction) => {
                    report.memories_hard_deleted = eviction.evicted;
                    report.eviction = eviction;
                }
                Err(e) => {
                    tracing::warn!(
                        report = ?report, error = %e,
                        "consolidation: eviction pass failed (Steps 1-5 already committed)"
                    );
                    return Err(e);
                }
            }
        }

        // spec-07 R15: the memory-synthesis pass, after Steps 1-4 (and their
        // re-index follow-ups above) and before Step 5 recalibration — see
        // this method's own R15 guard above, which already guarantees
        // `enhancer_opt.is_some()` whenever `opts.synthesise` is `true`.
        #[cfg(feature = "llm")]
        if opts.synthesise {
            let enhancer = enhancer_opt
                .as_ref()
                .expect("opts.synthesise implies a usable enhancer (checked before Step 1)");
            let synth_result = self
                .run_synthesis(enhancer as &dyn crate::synthesis::ClusterSynthesiser)
                .await;
            report.llm_calls_made =
                crate::llm::validator::ConsolidationEnhancer::calls_made(enhancer);
            report.llm_budget_skipped = enhancer.skipped_llm_calls();
            report.llm_deadline_hit = report.llm_deadline_hit || enhancer.deadline_hit();
            match synth_result {
                Ok(synth_report) => report.synthesis = synth_report,
                Err(e) => {
                    tracing::warn!(
                        report = ?report, error = %e,
                        "consolidation: synthesis pass failed (Steps 1-5 already committed)"
                    );
                    return Err(e);
                }
            }
        }

        // Step 5: Optional quantizer recalibration (HnswBackend-specific).
        // This step needs the concrete backend knowledge that only AgentMemory
        // has, so it lives here rather than in the free function.
        // `matches!` check is irrefutable without the `qdrant` feature (only one variant),
        // but is the correct future-proof pattern when the feature is enabled.
        if opts.recalibrate_quantizer
            && matches!(
                self.config.vector_backend,
                crate::config::VectorBackendKind::Hnsw
            )
        {
            // Re-embed all remaining live items and rebuild the vector
            // index. Uses `embed_batch` (one native batch call for real
            // embedders — e.g. a single ONNX invocation for
            // `FastEmbedEmbedder`) instead of paying per-call overhead
            // for every item.
            // F05a (Opus full-codebase review 2026-12-16): open the write journal BEFORE the
            // snapshot — the re-embedding below takes minutes, and writes landing in that window
            // were lost from vector search until the next restart.
            self.vector.begin_rebuild();
            let all_keys = tokio::task::block_in_place(|| self.store.list_all_keys())?;
            let mut live_keys: Vec<String> = Vec::with_capacity(all_keys.len());
            let mut contents: Vec<String> = Vec::with_capacity(all_keys.len());
            for key in &all_keys {
                if let Some(item) = tokio::task::block_in_place(|| self.store.get_item(key))? {
                    live_keys.push(key.clone());
                    contents.push(item.content);
                }
            }
            let embeddings = self.embedder.embed_batch(&contents).await?;
            let items_with_embeddings: Vec<(String, Vec<f32>)> =
                live_keys.into_iter().zip(embeddings).collect();
            tokio::task::block_in_place(|| self.vector.rebuild(&items_with_embeddings))?;
            report.quantizer_recalibrated = true;
        }

        // Flush after consolidation: commit any pending fulltext writes
        // and persist the concept graph snapshot so merges/archives
        // performed above are reflected on disk immediately (rather than
        // waiting for the background commit window).
        self.flush().await?;

        Ok(report)
    }
}
