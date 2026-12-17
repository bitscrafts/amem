impl AgentMemory {

    /// Store (or overwrite, if `key` already exists) a memory item.
    ///
    /// Coordinates every subsystem for one logical write: embeds
    /// `content` (via `self.embedder`), then — inside a single
    /// `block_in_place` bridge, since every remaining step is synchronous
    /// CPU/disk work — persists the record + index tables atomically (via
    /// `self.store.store_item`), persists the raw embedding, inserts/
    /// updates the in-memory vector index (including the pending-vectors/
    /// quantization-calibration dance documented on `crate::quantize`
    /// when `HnswBackend` is active), adds `content` to the tantivy
    /// writer, and updates the in-memory concept graph.
    ///
    /// **Consistency contract (Phase 3)** — see `src/README.md`:
    /// the `redb` transaction inside `store_item` is the atomic, durable
    /// unit (redb is the source of truth). The tantivy document is only
    /// *buffered* here — **no commit happens on this hot path**. The
    /// background commit task makes it searchable within
    /// [`COMMIT_WINDOW`] (or sooner, after [`COMMIT_BATCH_SIZE`] pending
    /// docs), and also snapshots the concept graph after each commit. A
    /// crash may therefore lose up to ~500 ms of fulltext/graph
    /// *visibility* — never the items themselves, which are rebuilt from
    /// redb. Call [`flush`][Self::flush] when read-after-write search
    /// visibility is required.
    pub async fn store_insight(&self, key: &str, content: &str, metadata: Metadata) -> Result<()> {
        // Telemetry switch (operator, 2026-12-16): with AGENT_MEMORY_TELEMETRY=0 a telemetry row
        // (`workspace/activity/...`) is accepted with 200 but not stored — no embed, no index, no graph.
        if !crate::telemetry::telemetry_enabled() && crate::telemetry::is_telemetry_key(key) {
            tracing::debug!(
                key,
                "telemetry disabled (AGENT_MEMORY_TELEMETRY) — row not stored"
            );
            return Ok(());
        }
        // 1. Embed the content for vector indexing (async; FastEmbed
        //    bridges its own blocking ONNX call internally).
        let t_start = std::time::Instant::now();
        let embedding = self.embedder.embed(content).await?;
        let embed_us = t_start.elapsed().as_micros() as u64;
        let t_redb = std::time::Instant::now();
        let mut redb_us = 0u64;
        let mut hnsw_us = 0u64;
        let mut fulltext_us = 0u64;
        let mut graph_us = 0u64;
        let telemetry = crate::telemetry::is_telemetry_key(key);
        let _ = &t_redb;

        // 2. Build the MemoryItem to persist.
        let item = MemoryItem {
            key: key.to_string(),
            content: content.to_string(),
            metadata,
        };

        // 3. All remaining subsystem updates are synchronous (redb write
        //    txns, HNSW insert, tantivy add_document, graph update) —
        //    bridge them once, coherently, instead of per call.
        tokio::task::block_in_place(|| -> Result<()> {
            // 3a. Persist the record, all index tables, AND the raw
            //     embedding (VECTORS row, for the startup HNSW rebuild)
            //     atomically in ONE redb transaction. This is the
            //     source-of-truth write, and the single durable fsync on
            //     this path (Phase 3: previously two transactions = two
            //     fsyncs per store).
            self.store.store_item_with_vector(&item, &embedding)?;
            redb_us = t_redb.elapsed().as_micros() as u64;

            // 3b. Update the in-memory vector index (best-effort; redb is
            //     the source of truth).
            let t_hnsw = std::time::Instant::now();
            self.vector.insert(key, &embedding)?;
            hnsw_us = t_hnsw.elapsed().as_micros() as u64;

            // 3c. Buffer the document in the tantivy writer (cheap,
            //     in-memory). Committed later by the background task /
            //     flush() / Drop — never here.
            let t_ft = std::time::Instant::now();
            self.fulltext
                .index_item(key, content, &item.metadata.tags)?;
            fulltext_us = t_ft.elapsed().as_micros() as u64;

            // 3d. Update the in-memory concept graph. Snapshotting to
            //     disk is deferred to the background commit task.
            //     Skipped entirely when the graph is disabled (spec-05).
            //     O1 (Opus full-codebase review 2026-12-16): telemetry rows are NOT indexed into
            //     the concept graph — they are ~90% of items, their vocabulary dominated the graph
            //     (584k nodes / 6.29M edges) and every ledger write took its write lock. The
            //     concept graph is not a search reader, so this changes no ranking.
            if self.graph_enabled && !telemetry {
                let t_g = std::time::Instant::now();
                let _ = self.graph.index_item(content, &item.metadata.tags);
                graph_us = t_g.elapsed().as_micros() as u64;
            }
            Ok(())
        })?;

        // 4. Tell the background commit task there is work pending.
        self.pending_docs.fetch_add(1, Ordering::SeqCst);
        self.commit_notify.notify_one();

        // M4: record the per-stage timings of this write (ring of the last WRITE_TIMINGS_CAP).
        let timings = WriteTimings {
            embed_us,
            redb_us,
            hnsw_us,
            fulltext_us,
            graph_us,
            total_us: t_start.elapsed().as_micros() as u64,
            telemetry,
        };
        if let Ok(mut ring) = self.write_timings.lock() {
            if ring.len() >= WRITE_TIMINGS_CAP {
                ring.pop_front();
            }
            ring.push_back(timings);
        }
        Ok(())
    }

    /// Force pending fulltext writes and the concept-graph snapshot to
    /// disk, and reload the cached tantivy reader — guaranteeing that
    /// every `store_insight` that completed before this call is visible
    /// to subsequent searches (deterministic read-after-write).
    ///
    /// Cheap when nothing is pending (an empty tantivy commit + graph
    /// snapshot). Intended for tests and for callers that need immediate
    /// search visibility; normal operation relies on the background
    /// commit task (<= 500 ms visibility lag).
    /// spec-04: note that an item was returned to a caller.
    ///
    /// Called AFTER the `k` cut, so candidates ranked below the cut are never
    /// counted — they were not shown to anyone. Pure in-memory bookkeeping: no
    /// store write, no await, so the query path pays no I/O for it.
    fn note_surfaced(&self, key: &str, now: i64) {
        if crate::tracking::suppressed() {
            return;
        }
        let mut guard = match self.usage_deltas.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let d = guard.entry(key.to_string()).or_default();
        d.surfaced = d.surfaced.saturating_add(1);
        d.last = Some(now);
    }

    /// spec-04: note that an item was fetched directly by key.
    fn note_read(&self, key: &str, now: i64) {
        if crate::tracking::suppressed() {
            return;
        }
        let mut guard = match self.usage_deltas.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let d = guard.entry(key.to_string()).or_default();
        d.read = d.read.saturating_add(1);
        d.last = Some(now);
    }

    /// spec-04: the stored usage record for `key`, if the item has ever been
    /// surfaced or read.
    ///
    /// Flushes pending deltas first, so a caller observes its own reads rather
    /// than a stale record. Returns `Ok(None)` for an untouched item — never a
    /// fabricated zero record.
    pub async fn usage_for(&self, key: &str) -> Result<Option<crate::types::UsageRecord>> {
        let key = key.to_string();
        let store = self.store.clone();
        let deltas = Arc::clone(&self.usage_deltas);
        tokio::task::block_in_place(move || {
            flush_usage_deltas(&store, &deltas)?;
            store.read_usage(&key)
        })
    }

    /// spec-06 R12 test support: read the store's `USAGE` row for `key`
    /// directly, WITHOUT flushing pending deltas first (unlike
    /// [`usage_for`][Self::usage_for], which flushes as its first step).
    /// Lets a caller observe that the query path (`retrieve_semantic`)
    /// performs no store write of its own — a delta queued by
    /// `note_surfaced`/`note_read` stays in-memory until an explicit
    /// `flush()`, the background commit task, or `consolidate()`.
    ///
    /// `#[doc(hidden)]`: this exists ONLY so `integration_usage_retention.rs`
    /// can observe the pre-flush state. It is not part of the supported API
    /// — do not call it from production code (`agent-memory-server`,
    /// `agent-memory-mcp`, or `client.rs`).
    #[doc(hidden)]
    pub async fn usage_store_peek(&self, key: &str) -> Result<Option<crate::types::UsageRecord>> {
        let key = key.to_string();
        let store = self.store.clone();
        tokio::task::block_in_place(move || store.read_usage(&key))
    }

    /// M4: snapshot of the last recorded write stage timings, oldest first.
    pub fn write_timings(&self) -> Vec<WriteTimings> {
        self.write_timings
            .lock()
            .map(|r| r.iter().copied().collect())
            .unwrap_or_default()
    }

    /// M4: drop the recorded timings (a measurement starts from a clean slate).
    pub fn clear_write_timings(&self) {
        if let Ok(mut r) = self.write_timings.lock() {
            r.clear();
        }
    }

    /// Concept graph node names for tests and diagnostics (`None` when the graph is disabled).
    #[doc(hidden)]
    pub fn concept_graph_nodes(&self) -> Option<Vec<String>> {
        if self.graph_enabled {
            Some(self.graph.debug_shape().0)
        } else {
            None
        }
    }

    /// Deterministic fulltext layout (DEF-033): merge every committed segment into one. Used by
    /// tests that compare BM25 scores across two independently built stores.
    pub async fn compact_fulltext(&self) -> Result<()> {
        tokio::task::block_in_place(|| self.fulltext.merge_to_one_segment().map(|_| ()))
    }

    pub async fn flush(&self) -> Result<()> {
        // Claim any pending docs so the background task doesn't schedule
        // a redundant follow-up commit for them.
        self.pending_docs.swap(0, Ordering::SeqCst);
        // spec-04 R6: usage deltas are flushed here too, not only by the
        // background task, so an explicit flush() is a full durability point.
        flush_usage_deltas(&self.store, &self.usage_deltas)?;
        tokio::task::block_in_place(|| -> Result<()> {
            // Unconditional commit: even if the background task claimed
            // the counter first, the writer mutex inside `commit` makes
            // this call block until that commit finishes, and the
            // subsequent reader reload guarantees visibility on return.
            self.fulltext.commit()?;
            // spec-05 R6: deliberately NOT saving a concept-graph snapshot.
            //
            // The graph is now DERIVED from `ITEMS` at startup
            // (`rebuild_from_items`), so a snapshot is never read back and
            // writing one is pure cost: it was 1.3 GB of JSON, reserialised on
            // every commit, and it was the reason a consolidation pass took
            // 9-12 minutes (register C43). Nothing else reads it —
            // `ConceptGraph::load` is now reached only from a test.
            //
            // Keeping the write would also be actively harmful: a snapshot
            // captures the DRIFTED graph (phantom edges from C44, missing nodes
            // from C46), so persisting it would offer a future reader a wrong
            // graph where a rebuild gives a right one.
            Ok(())
        })
    }

    /// Number of tantivy commits performed since this instance was
    /// opened. Observability hook for tests asserting commit batching —
    /// see [`FulltextIndex::commit_count`].
    pub fn fulltext_commit_count(&self) -> usize {
        self.fulltext.commit_count()
    }

    /// Retrieve up to `limit` items scoped to `topic` (via
    /// `self.store.list_by_topic`, resolving keys through
    /// `self.store.get_items_batch`), most-recent first.
    pub async fn retrieve_for_topic(&self, topic: &str, limit: usize) -> Result<Vec<MemoryItem>> {
        let keys = tokio::task::block_in_place(|| self.store.list_by_topic(topic))?;

        let items_opt = tokio::task::block_in_place(|| self.store.get_items_batch(&keys))?;

        let mut items: Vec<MemoryItem> = items_opt.into_iter().flatten().collect();

        // Sort most-recent first.
        items.sort_by_key(|b| std::cmp::Reverse(b.metadata.timestamp));
        items.truncate(limit);
        // spec-04 R3: this path has its OWN truncate and does not go through
        // `retrieve_semantic` (the spec's single-site premise was wrong), so it
        // must count here too or it would record nothing.
        let now = Utc::now().timestamp();
        for item in &items {
            self.note_surfaced(&item.key, now);
        }
        Ok(items)
    }

    /// Retrieve up to `limit` items tagged with `tag` (via
    /// `self.store.list_by_tag`, resolving keys through
    /// `self.store.get_items_batch`), most-recent first.
    pub async fn retrieve_by_tag(&self, tag: &str, limit: usize) -> Result<Vec<MemoryItem>> {
        let keys = tokio::task::block_in_place(|| self.store.list_by_tag(tag))?;

        let items_opt = tokio::task::block_in_place(|| self.store.get_items_batch(&keys))?;

        let mut items: Vec<MemoryItem> = items_opt.into_iter().flatten().collect();

        // Sort most-recent first.
        items.sort_by_key(|b| std::cmp::Reverse(b.metadata.timestamp));
        items.truncate(limit);
        // spec-04 R3: own truncate, own count (see retrieve_for_topic).
        let now = Utc::now().timestamp();
        for item in &items {
            self.note_surfaced(&item.key, now);
        }
        Ok(items)
    }
}
