impl AgentMemory {

    /// spec-07 (register C39 stage 6): run one memory-synthesis pass.
    ///
    /// For `d` in `1..=MAX_SYNTHESIS_DEPTH`, re-reads the live corpus (so
    /// depth 2 sees any depth-1 syntheses this same run just wrote),
    /// deterministically selects clusters ([`crate::synthesis::
    /// select_clusters`]), skips clusters whose [`crate::synthesis::
    /// synthesis_key`] already names a live item (counted
    /// `skipped_existing`), then calls `synth` sequentially for at most
    /// [`crate::synthesis::MAX_SYNTHESIS_CALLS_PER_RUN`] clusters in total
    /// across both levels within [`crate::synthesis::
    /// SYNTHESIS_DEADLINE_SECS`] of wall clock — clusters beyond either
    /// bound are counted `clusters_deferred` and are candidates again on
    /// the next run.
    ///
    /// **G6**: every accepted draft is written through
    /// [`Self::store_insight`] — never `RedbStore::store_item` — because
    /// that is the only path that embeds, indexes fulltext, and updates the
    /// graph; a synthesis written any other way would exist but be
    /// unreachable from [`Self::retrieve_semantic`].
    ///
    /// Returns [`crate::error::Error::SynthesisFailed`] iff `attempted > 0
    /// && written == 0` (R11) — a run that attempted nothing (no eligible
    /// clusters, or every candidate already had a live synthesis / was
    /// deferred) is `Ok` with an all-zero report.
    pub async fn run_synthesis(
        &self,
        synth: &dyn crate::synthesis::ClusterSynthesiser,
    ) -> Result<crate::synthesis::SynthesisReport> {
        use crate::synthesis::{
            MAX_SYNTHESIS_CALLS_PER_RUN, MAX_SYNTHESIS_DEPTH, RejectReason,
            SYNTHESIS_DEADLINE_SECS, SynthesisAttempt, SynthesisReport, select_clusters,
            synthesis_key, validate_draft,
        };

        let start = std::time::Instant::now();
        let mut report = SynthesisReport::default();
        let mut calls_made = 0usize;

        for depth in 1..=MAX_SYNTHESIS_DEPTH {
            let all_keys = tokio::task::block_in_place(|| self.store.list_all_keys())?;
            let items_batch =
                tokio::task::block_in_place(|| self.store.get_items_batch(&all_keys))?;
            let corpus: Vec<MemoryItem> = items_batch.into_iter().flatten().collect();

            let selection = select_clusters(&corpus, depth);
            report.clusters_found += selection.clusters.len();
            report.concepts_too_common += selection.too_common;
            report.clusters_overlapping += selection.overlapping;
            report.malformed_depth += selection.malformed_depth;

            for cluster in selection.clusters {
                let key = synthesis_key(&cluster);
                let existing = tokio::task::block_in_place(|| self.store.get_item(&key))?;
                if existing.is_some() {
                    report.skipped_existing += 1;
                    continue;
                }

                if calls_made >= MAX_SYNTHESIS_CALLS_PER_RUN
                    || start.elapsed().as_secs() >= SYNTHESIS_DEADLINE_SECS
                {
                    report.clusters_deferred += 1;
                    continue;
                }
                calls_made += 1;
                report.attempted += 1;

                match synth.synthesise_cluster(&cluster).await {
                    // spec-39 R4: budget/deadline refusal — nothing was attempted; never counted
                    // as a decline or a failure.
                    SynthesisAttempt::Skipped => {
                        report.skipped_budget += 1;
                    }
                    SynthesisAttempt::Declined => {
                        report.declined += 1;
                        tracing::warn!(
                            topic = %cluster.topic, concept = %cluster.concept, depth = cluster.depth,
                            reason = "declined", "synthesis attempt produced nothing"
                        );
                    }
                    SynthesisAttempt::CallFailed(detail) => {
                        report.call_failures += 1;
                        tracing::warn!(
                            topic = %cluster.topic, concept = %cluster.concept, depth = cluster.depth,
                            reason = %detail, "synthesis call failed"
                        );
                    }
                    SynthesisAttempt::Unparseable => {
                        report.unparseable += 1;
                        tracing::warn!(
                            topic = %cluster.topic, concept = %cluster.concept, depth = cluster.depth,
                            reason = "unparseable", "synthesis call returned no usable verdict"
                        );
                    }
                    SynthesisAttempt::Draft(draft) => match validate_draft(&draft, &cluster) {
                        Err(reason) => {
                            match reason {
                                RejectReason::TooFewCitations
                                | RejectReason::CitationOutsideCluster => {
                                    report.rejected_citations += 1
                                }
                                RejectReason::DepthExceeded => report.rejected_depth += 1,
                                RejectReason::ContentLength => report.rejected_content += 1,
                            }
                            tracing::warn!(
                                topic = %cluster.topic, concept = %cluster.concept, depth = cluster.depth,
                                reason = ?reason, "synthesis draft rejected"
                            );
                        }
                        Ok(item) => {
                            // G6: the reachable write path — see this
                            // method's doc comment for why this is the only
                            // path a synthesis may ever be written through.
                            match self
                                .store_insight(&item.key, &item.content, item.metadata.clone())
                                .await
                            {
                                Ok(()) => {
                                    report.written += 1;
                                    report.written_keys.push(item.key);
                                }
                                Err(e) => {
                                    report.write_failures += 1;
                                    tracing::warn!(
                                        topic = %cluster.topic, concept = %cluster.concept,
                                        depth = cluster.depth, reason = %e,
                                        "synthesis store_insight failed"
                                    );
                                }
                            }
                        }
                    },
                }
            }
        }

        // Read-after-write: a caller that inspects `written_keys` via
        // `retrieve_semantic`/`retrieve_by_tag` immediately after this
        // returns must see them.
        self.flush().await?;

        if report.attempted > 0 && report.written == 0 {
            let detail = format!(
                "clusters_found={} attempted={} written={} declined={} skipped_budget={} call_failures={} \
                 unparseable={} rejected_citations={} rejected_depth={} rejected_content={} \
                 write_failures={} skipped_existing={} clusters_deferred={} \
                 concepts_too_common={} clusters_overlapping={} malformed_depth={}",
                report.clusters_found,
                report.attempted,
                report.written,
                report.declined,
                report.skipped_budget,
                report.call_failures,
                report.unparseable,
                report.rejected_citations,
                report.rejected_depth,
                report.rejected_content,
                report.write_failures,
                report.skipped_existing,
                report.clusters_deferred,
                report.concepts_too_common,
                report.clusters_overlapping,
                report.malformed_depth,
            );
            tracing::warn!(report = ?report, "synthesis run attempted clusters and wrote none");
            return Err(crate::error::Error::SynthesisFailed {
                attempted: report.attempted,
                detail,
            });
        }

        Ok(report)
    }
}

// ---------------------------------------------------------------------------
// Background commit task + Drop (Phase 3 write-path batching)
// ---------------------------------------------------------------------------

/// Spawn the background fulltext-commit task.
///
/// **Mechanism**: `AtomicUsize` pending-doc counter + `tokio::sync::Notify`
/// wakeup + `tokio::select!` batching window. The task:
///
/// 1. Sleeps until at least one document is pending (`Notify` stores a
///    permit, so a notification sent while the task is between waits is
///    never lost — the counter is re-checked after every wakeup anyway).
/// 2. Opens a [`COMMIT_WINDOW`] batching window anchored at the first
///    uncommitted document, collecting further wakeups until either
///    [`COMMIT_BATCH_SIZE`] documents are pending or the window expires.
/// 3. Runs the commit (tantivy commit + reader reload + concept-graph
///    snapshot) inside `spawn_blocking`, off the async workers.
///
/// The counter is `swap(0)`-claimed before committing, so a concurrent
/// [`AgentMemory::flush`] and this task never double-commit the same
/// batch (a lost race costs at most one extra cheap empty commit, never
/// lost visibility — the tantivy writer mutex serializes the commits
/// themselves). Deadlock-free by construction: the only shared locks are
/// the tantivy writer mutex and the graph `RwLock`, both acquired one at
/// a time by leaf calls.
/// spec-04: write accumulated usage deltas into the `USAGE` table.
///
/// Merges each in-memory delta into the stored `UsageRecord` (so a record
/// accumulates across flushes rather than being overwritten) and writes the
/// batch in one transaction. The map is drained only after a successful write,
/// so a failed flush keeps the deltas for the next window rather than dropping
/// them silently.
fn merge_usage_deltas_back(
    deltas: &std::sync::Mutex<HashMap<String, UsageDelta>>,
    taken: HashMap<String, UsageDelta>,
) {
    let mut guard = match deltas.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    for (key, delta) in taken {
        let e = guard.entry(key).or_default();
        e.surfaced = e.surfaced.saturating_add(delta.surfaced);
        e.read = e.read.saturating_add(delta.read);
        e.last = match (e.last, delta.last) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
    }
}

fn flush_usage_deltas(
    store: &RedbStore,
    deltas: &std::sync::Mutex<HashMap<String, UsageDelta>>,
) -> Result<()> {
    // O2 (Opus full-codebase review 2026-12-16): take the pending deltas OUT of the mutex and do the
    // I/O (read_usage + write_usage_batch, which includes a redb transaction and an fsync) with the
    // lock RELEASED, so note_surfaced/note_read on the search path never wait behind a flush. On
    // any error the taken deltas are merged back so no usage is lost.
    let taken: HashMap<String, UsageDelta> = {
        let mut guard = match deltas.lock() {
            Ok(g) => g,
            // A poisoned lock must not kill the commit task; recover the data.
            Err(poisoned) => poisoned.into_inner(),
        };
        if guard.is_empty() {
            return Ok(());
        }
        std::mem::take(&mut *guard)
    };

    let now = Utc::now().timestamp();
    let mut batch: Vec<(String, crate::types::UsageRecord)> = Vec::with_capacity(taken.len());
    let mut result: Result<()> = Ok(());
    for (key, delta) in taken.iter() {
        let rec_opt = match store.read_usage(key) {
            Ok(r) => r,
            Err(e) => {
                result = Err(e);
                break;
            }
        };
        let mut rec = rec_opt.unwrap_or_default();
        // Apply through `note` so the per-day cap and the day rollover are the
        // SAME logic the pure unit tests exercise — flush must not have its own
        // policy.
        for _ in 0..delta.surfaced {
            rec.note(crate::types::UsageKind::Surfaced, delta.last.unwrap_or(now));
        }
        for _ in 0..delta.read {
            rec.note(crate::types::UsageKind::Read, delta.last.unwrap_or(now));
        }
        batch.push((key.clone(), rec));
    }
    if result.is_ok() {
        result = store.write_usage_batch(&batch);
    }
    if result.is_err() {
        merge_usage_deltas_back(deltas, taken);
    }
    result
}

fn spawn_commit_task(
    fulltext: Arc<FulltextIndex>,
    // spec-05 R6: no `graph` parameter. The commit task used to write the
    // concept-graph snapshot; the graph is now derived from `ITEMS` at startup,
    // so there is nothing to persist.
    pending: Arc<AtomicUsize>,
    notify: Arc<tokio::sync::Notify>,
    usage_deltas: Arc<std::sync::Mutex<HashMap<String, UsageDelta>>>,
    store: RedbStore,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            // Phase 1: wait for the first uncommitted document OR a pending
            // usage delta (spec-04). Usage alone must wake the task: a read
            // produces no document, so waiting only on `pending` would leave
            // usage records unflushed indefinitely on a read-only workload.
            while pending.load(Ordering::SeqCst) == 0
                && usage_deltas.lock().map(|d| d.is_empty()).unwrap_or(true)
            {
                notify.notified().await;
            }

            // Phase 2: batching window — commit when either the batch
            // size is reached or the window (anchored at the first
            // pending doc) expires.
            let deadline = tokio::time::Instant::now() + COMMIT_WINDOW;
            while pending.load(Ordering::SeqCst) < COMMIT_BATCH_SIZE {
                tokio::select! {
                    _ = notify.notified() => {}
                    _ = tokio::time::sleep_until(deadline) => break,
                }
            }

            // Phase 3: commit off the async workers. Skip if a concurrent
            // flush() already claimed the pending docs.
            let ft = Arc::clone(&fulltext);
            let p = Arc::clone(&pending);
            let ud = Arc::clone(&usage_deltas);
            let st = store.clone();
            let joined = tokio::task::spawn_blocking(move || -> Result<()> {
                let docs_pending = p.swap(0, Ordering::SeqCst) != 0;
                if docs_pending {
                    ft.commit()?;
                    // spec-05 R6: no graph snapshot is saved. The graph is
                    // derived from `ITEMS` at startup, so persisting it was
                    // 1.3 GB of JSON rewritten on every commit for a file
                    // nothing read (register C43).
                }
                // spec-04: flush usage in the same window. A failure here must
                // NOT fail the read that produced it — the read already
                // returned — so it is logged, never propagated.
                if let Err(e) = flush_usage_deltas(&st, &ud) {
                    tracing::warn!(error = %e, "background usage flush failed");
                }
                Ok(())
            })
            .await;
            match joined {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    tracing::warn!(error = %e, "background fulltext commit failed");
                }
                Err(e) => {
                    tracing::warn!(error = %e, "background commit task join failed");
                }
            }
        }
    })
}

/// Clean shutdown: stop the background commit task and synchronously
/// flush anything still pending, so a drop-then-reopen sequence (tests,
/// process restart) observes every completed `store_insight`.
///
/// Plain synchronous calls (no `block_in_place`) because `Drop` may run
/// outside a tokio runtime context entirely; the brief blocking commit is
/// acceptable at shutdown. If the background task is mid-commit inside
/// `spawn_blocking` (which `abort` cannot interrupt), the tantivy writer
/// mutex makes the final commit below wait for it — never race it.
impl Drop for AgentMemory {
    fn drop(&mut self) {
        self.commit_task.abort();
        self.pending_docs.swap(0, Ordering::SeqCst);
        // spec-04 R6: a drop-then-reopen sequence (tests, process restart) must
        // observe every completed read, exactly as it observes every stored
        // document. Synchronous, like the commits below.
        if let Err(e) = flush_usage_deltas(&self.store, &self.usage_deltas) {
            tracing::warn!(error = %e, "final usage flush on Drop failed");
        }
        if let Err(e) = self.fulltext.commit() {
            tracing::warn!(error = %e, "final fulltext commit on Drop failed");
        }
        // spec-05 R6: no snapshot to write — see the note in `flush()`. The
        // graph is derived from `ITEMS`, so there is nothing to persist and
        // `Drop` only needs to close the fulltext index.
    }
}
