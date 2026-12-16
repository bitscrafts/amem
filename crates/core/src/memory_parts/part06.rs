impl AgentMemory {

    /// spec-08 R8: condense-then-evict. The **only** path in this crate that
    /// permanently (hard-)deletes anything — see `crate::condense`'s module
    /// doc and the spec's "the failure direction" note for why every
    /// ordering choice below is load-bearing, not incidental.
    ///
    /// Phases, exactly, each phase completing (and — where noted — flushing)
    /// before the next begins:
    ///
    /// 1. List archived keys older than `grace_days`, sorted ascending;
    ///    the first [`crate::condense::MAX_EVICTIONS_PER_RUN`] proceed, the
    ///    rest are `deferred`.
    /// 2. Per candidate: classify ([`crate::condense::classify_candidate`]);
    ///    a `Skip*` outcome only increments its counter. A `Condense` outcome
    ///    writes [`crate::condense::build_condensation`]'s output through
    ///    [`Self::store_insight`] — **never** `RedbStore::store_item` (G6: the
    ///    raw path is unreachable from `retrieve_semantic`).
    /// 3. [`Self::flush`] once — commits every condensation's BM25 doc.
    /// 4. Per written condensation: [`crate::condense::condensation_proven`]
    ///    against the freshly re-read redb row and
    ///    [`crate::fulltext::FulltextIndex::contains_key`]. Unproven ->
    ///    `unproven`, and the body stays archived.
    /// 5. Per proven candidate: [`crate::fulltext::FulltextIndex::remove_item_if`]
    ///    with a gate that runs
    ///    [`crate::store::RedbStore::hard_delete_archived_unless_live`] —
    ///    the conditional redb delete happens INSIDE the fulltext writer
    ///    lock, so the body is never removed from `ARCHIVE` while a
    ///    concurrent write could be racing to make its key live again
    ///    (corrected #5).
    /// 6. [`Self::flush`] once more — commits the ghost-doc deletions.
    /// 7. [`crate::error::Error::EvictionFailed`] iff `attempted > 0 &&
    ///    evicted == 0` (same C22/spec-07-R11 shape: a non-empty attempt that
    ///    evicted nothing is a signal, not a quiet zero).
    pub async fn run_eviction(&self, grace_days: f64) -> Result<crate::condense::EvictionReport> {
        use crate::condense::{
            CandidateAction, EvictionReport, MAX_EVICTIONS_PER_RUN, build_condensation,
            classify_candidate, condensation_proven, condensed_key,
        };
        use crate::store::ConditionalDelete;

        let mut report = EvictionReport::default();

        // Phase 1.
        let cutoff = Utc::now() - chrono::Duration::seconds((grace_days * 86400.0) as i64);
        let mut candidates =
            tokio::task::block_in_place(|| self.store.list_archived_older_than(cutoff))?;
        candidates.sort();
        report.candidates = candidates.len();
        let take_n = candidates.len().min(MAX_EVICTIONS_PER_RUN);
        report.deferred = candidates.len() - take_n;
        candidates.truncate(take_n);

        // Phase 2: classify + condense. `attempted_keys` pairs the original
        // archived key with the condensation MemoryItem just written, so
        // phase 4 can re-read and prove it without recomputing anything.
        let mut attempted_keys: Vec<(String, MemoryItem)> = Vec::new();
        for key in &candidates {
            let archived_opt = tokio::task::block_in_place(|| self.store.get_archived(key))?;
            let Some((archived, _archived_at)) = archived_opt else {
                report.vanished += 1;
                continue;
            };
            let live_same_key = tokio::task::block_in_place(|| self.store.get_item(key))?.is_some();
            let ck = condensed_key(key);
            let live_condensation = tokio::task::block_in_place(|| self.store.get_item(&ck))?;
            let condensation_archived =
                tokio::task::block_in_place(|| self.store.get_archived(&ck))?.is_some();

            let action = classify_candidate(
                &archived,
                live_same_key,
                live_condensation.as_ref(),
                condensation_archived,
            );

            match action {
                CandidateAction::SkipArchivedCondensation => {
                    report.skipped_archived_condensation += 1;
                }
                CandidateAction::SkipLiveKey => {
                    report.skipped_live_key += 1;
                }
                CandidateAction::SkipCondensationArchived => {
                    report.skipped_condensation_archived += 1;
                }
                CandidateAction::SkipKeySquatted => {
                    report.skipped_key_squatted += 1;
                }
                CandidateAction::Condense => {
                    report.attempted += 1;
                    let already_live = live_condensation.is_some();
                    let c = build_condensation(&archived);
                    match self
                        .store_insight(&c.key, &c.content, c.metadata.clone())
                        .await
                    {
                        Ok(()) => {
                            if already_live {
                                report.condensations_rewritten += 1;
                            } else {
                                report.condensations_written += 1;
                            }
                            attempted_keys.push((key.clone(), c));
                        }
                        Err(e) => {
                            report.condense_failures += 1;
                            tracing::warn!(
                                key = %key, reason = %e,
                                "eviction: condensation write failed; body stays archived"
                            );
                        }
                    }
                }
            }
        }

        // Phase 3.
        self.flush().await?;

        // Phase 4: proof.
        let mut proven_keys: Vec<String> = Vec::new();
        for (original_key, c) in &attempted_keys {
            let stored = tokio::task::block_in_place(|| self.store.get_item(&c.key))?;
            let has_doc = self.fulltext.contains_key(&c.key)?;
            if condensation_proven(c, stored.as_ref(), has_doc) {
                proven_keys.push(original_key.clone());
            } else {
                report.unproven += 1;
                tracing::warn!(
                    key = %original_key,
                    "eviction: condensation unproven; body stays archived, condensation stays live"
                );
            }
        }

        // Phase 5: guarded evict. `outcome_cell` is the side channel the gate
        // uses to report WHICH `ConditionalDelete` outcome it hit — the gate
        // itself, per `remove_item_if`'s contract, only returns a bool.
        for key in &proven_keys {
            let outcome_cell: std::cell::Cell<Option<ConditionalDelete>> =
                std::cell::Cell::new(None);
            let store = self.store.clone();
            let key_owned = key.clone();
            let gate_result = tokio::task::block_in_place(|| {
                self.fulltext.remove_item_if(key, || {
                    let outcome = store.hard_delete_archived_unless_live(&key_owned)?;
                    let deleted = matches!(outcome, ConditionalDelete::Deleted);
                    outcome_cell.set(Some(outcome));
                    Ok(deleted)
                })
            });
            match gate_result {
                Ok(_) => match outcome_cell.take() {
                    Some(ConditionalDelete::Deleted) => {
                        report.evicted += 1;
                        report.evicted_keys.push(key.clone());
                    }
                    Some(ConditionalDelete::LiveKeyPresent) => {
                        report.evict_live_raced += 1;
                    }
                    Some(ConditionalDelete::NotArchived) => {
                        report.evict_not_archived += 1;
                    }
                    None => {
                        // The gate always sets this on `Ok`; unreachable in
                        // practice, but never silently drop an outcome.
                        report.evict_failures += 1;
                        tracing::warn!(
                            key = %key,
                            "eviction: guarded delete returned Ok with no recorded outcome"
                        );
                    }
                },
                Err(e) => {
                    report.evict_failures += 1;
                    tracing::warn!(key = %key, reason = %e, "eviction: guarded delete failed");
                }
            }
        }

        // Phase 6.
        self.flush().await?;

        // Phase 7 (R11).
        if report.attempted > 0 && report.evicted == 0 {
            let detail = format!(
                "candidates={} deferred={} vanished={} skipped_archived_condensation={} \
                 skipped_live_key={} skipped_condensation_archived={} skipped_key_squatted={} \
                 attempted={} condensations_written={} condensations_rewritten={} \
                 condense_failures={} unproven={} evicted={} evict_live_raced={} \
                 evict_not_archived={} evict_failures={}",
                report.candidates,
                report.deferred,
                report.vanished,
                report.skipped_archived_condensation,
                report.skipped_live_key,
                report.skipped_condensation_archived,
                report.skipped_key_squatted,
                report.attempted,
                report.condensations_written,
                report.condensations_rewritten,
                report.condense_failures,
                report.unproven,
                report.evicted,
                report.evict_live_raced,
                report.evict_not_archived,
                report.evict_failures,
            );
            tracing::warn!(report = ?report, "eviction attempted candidates and evicted none");
            return Err(crate::error::Error::EvictionFailed {
                attempted: report.attempted,
                detail,
            });
        }

        Ok(report)
    }

    /// Run one consolidation pass — see `crate::consolidate::consolidate`
    /// for the full algorithm. This method is the integration point
    /// between that free function (generic over `&dyn VectorBackend`) and
    /// any backend-specific step (currently: quantizer recalibration,
    /// which requires concrete knowledge of whether `HnswBackend` is
    /// active — see the doc comment on
    /// `crate::consolidate::consolidate`'s "Optional recalibration" step).
    /// Retrieve catalog (summary) entries for all items accessible to `topic`:
    /// topic-scoped, global, and shared items, sorted by importance descending.
    ///
    /// Each entry contains: key, title (first line of content with # stripped),
    /// insight_type (extracted from first type:* tag), filtered tags (excluding
    /// type:* tags), importance, timestamp.
    pub async fn catalog(&self, topic: &str) -> Result<Vec<CatalogEntry>> {
        let all_keys = tokio::task::block_in_place(|| {
            let topic_keys = self.store.list_by_topic(topic).unwrap_or_default();
            let global_keys = self.store.list_global().unwrap_or_default();
            let shared_keys = self.store.list_shared_with(topic).unwrap_or_default();

            let mut combined = topic_keys;
            combined.extend(global_keys);
            combined.extend(shared_keys);
            combined.sort();
            combined.dedup();
            combined
        });

        let items = tokio::task::block_in_place(|| self.store.get_items_batch(&all_keys))?;

        let mut entries: Vec<CatalogEntry> = items
            .into_iter()
            .filter_map(|item_opt| {
                item_opt.map(|item| {
                    // Extract title: first non-empty line with # stripped
                    let title = item
                        .content
                        .lines()
                        .find(|l| !l.trim().is_empty())
                        .map(|l| l.trim_start_matches('#').trim().to_string())
                        .unwrap_or_else(|| item.content.chars().take(60).collect::<String>());

                    // Extract insight_type from first type:* tag
                    let insight_type = item
                        .metadata
                        .tags
                        .iter()
                        .find(|t| t.starts_with(crate::types::TYPE_TAG_PREFIX))
                        .and_then(|t| t.strip_prefix(crate::types::TYPE_TAG_PREFIX))
                        .map(|s| s.to_string());

                    // Filter tags: exclude type:* tags
                    let tags: Vec<String> = item
                        .metadata
                        .tags
                        .iter()
                        .filter(|t| !t.starts_with(crate::types::TYPE_TAG_PREFIX))
                        .cloned()
                        .collect();

                    CatalogEntry {
                        key: item.key,
                        title,
                        insight_type,
                        tags,
                        importance: item.metadata.importance,
                        timestamp: item.metadata.timestamp,
                    }
                })
            })
            .collect();

        // Sort by importance descending (stable; tie-break by key for determinism)
        entries.sort_by(|a, b| {
            b.importance
                .partial_cmp(&a.importance)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.key.cmp(&b.key))
        });

        Ok(entries)
    }

    /// Upsert (insert or enrich) a memory item. If the key is absent, creates
    /// a new item. If present, enriches the existing item by:
    /// - Merging content: appending new lines not already present
    /// - Merging tags: union, preserving order
    /// - Maximizing importance
    /// - Updating timestamp to now
    /// - Re-embedding and updating all indexes
    pub async fn upsert_insight(&self, item: MemoryItem) -> Result<UpsertOutcome> {
        // Check if key already exists
        let existing_opt = tokio::task::block_in_place(|| self.store.get_item(&item.key))?;

        match existing_opt {
            None => {
                // New item: use normal store_insight path (which handles embedding + indexing)
                self.store_insight(&item.key, &item.content, item.metadata)
                    .await?;
                Ok(UpsertOutcome::Created(item.key))
            }
            Some(existing) => {
                // Enrich: merge content, tags, maximize importance
                // Content merge: append new lines that aren't already present
                let mut merged_content = existing.content.clone();
                for line in item.content.lines() {
                    if !existing.content.contains(line) {
                        merged_content.push('\n');
                        merged_content.push_str(line);
                    }
                }

                // Tags: union, preserving order (old first, then new)
                let mut merged_tags = existing.metadata.tags.clone();
                for tag in &item.metadata.tags {
                    if !merged_tags.contains(tag) {
                        merged_tags.push(tag.clone());
                    }
                }

                // Importance: max of old and new
                let merged_importance = existing.metadata.importance.max(item.metadata.importance);

                // Build merged metadata
                let merged_metadata = Metadata {
                    topic: existing.metadata.topic,
                    related_topics: existing.metadata.related_topics,
                    tags: merged_tags,
                    scope: existing.metadata.scope,
                    timestamp: Utc::now(),
                    importance: merged_importance,
                };

                // Re-embed the merged content
                let embedding = self.embedder.embed(&merged_content).await?;

                // Persist with embedding in a single transaction
                let merged_item = MemoryItem {
                    key: item.key.clone(),
                    content: merged_content,
                    metadata: merged_metadata,
                };

                tokio::task::block_in_place(|| {
                    self.store.store_item_with_vector(&merged_item, &embedding)
                })?;

                // Update in-memory vector index
                self.vector.insert(&item.key, &embedding)?;

                // Buffer in tantivy (committed later by background task)
                self.fulltext.index_item(
                    &item.key,
                    &merged_item.content,
                    &merged_item.metadata.tags,
                )?;

                // Update concept graph.
                //
                // spec-05 R6: remove the OLD content first. `index_item` only
                // adds, so re-indexing merged content while the previous
                // content's pairs are still present double-counts every pair
                // the two versions share — the incremental graph then disagrees
                // with a rebuild from the same items. The parity test
                // `a_rebuilt_graph_equals_an_incrementally_built_one` caught
                // this with a concrete weight of 2 where the rebuild said 1.
                //
                // Removing first also handles the tags, which are a union on
                // enrich: a tag is a concept like any other, so the old tag set
                // must be decremented or an enriched item inflates every pair
                // involving a tag.
                let old_content = existing.content.clone();
                let old_tags = existing.metadata.tags.clone();
                if self.graph_enabled && !crate::telemetry::is_telemetry_key(&item.key) {
                    self.graph.remove_item(&old_content, &old_tags);
                    let _ = self
                        .graph
                        .index_item(&merged_item.content, &merged_item.metadata.tags);
                }

                // Notify background commit task
                self.pending_docs.fetch_add(1, Ordering::SeqCst);
                self.commit_notify.notify_one();

                Ok(UpsertOutcome::Enriched(item.key))
            }
        }
    }
}
