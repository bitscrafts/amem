impl AgentMemory {

    /// Hybrid semantic search: embed `query`, run it against
    /// `self.vector.search`, run the raw `query` string against
    /// `self.fulltext.search`, fuse both ranked lists via
    /// [`crate::search::reciprocal_rank_fusion`], apply
    /// [`crate::search::temporal_decay_multiplier`] to the fused scores,
    /// resolve the top `k` keys to full [`MemoryItem`]s, and return them
    /// paired with their final score.
    ///
    /// If `topic` is `Some`, results are additionally filtered/boosted to
    /// items whose `metadata.topic` matches (or whose `scope` makes them
    /// visible to that topic — `Global`/`Shared(topics)` containing it) —
    /// exact filter-vs-boost semantics TBD at implementation time, see
    /// `PLAN.md`'s cross-topic memory design notes in the workspace
    /// `CLAUDE.md` for the intended behavior (topic-scoped + global +
    /// shared should all be visible, not just exact-topic matches).
    pub async fn retrieve_semantic(
        &self,
        topic: Option<&str>,
        query: &str,
        k: usize,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        self.retrieve_semantic_with(topic, query, k, false).await
    }

    /// Same as [`retrieve_semantic`], with an explicit telemetry switch (DEF-053): telemetry rows
    /// (`workspace/activity/*`) are excluded from the ranking by default because they are the
    /// freshest rows and out-score old knowledge under the decay factor; `include_telemetry=true`
    /// restores the legacy behaviour for callers that explicitly want them.
    pub async fn retrieve_semantic_with(
        &self,
        topic: Option<&str>,
        query: &str,
        k: usize,
        include_telemetry: bool,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        use crate::search::{reciprocal_rank_fusion, temporal_decay_multiplier};

        // Excluding telemetry shrinks the candidate pool for a given k, so over-fetch more from
        // the fused lanes (still bounded: k is caller-bounded). DEF-066: telemetry is ~90-95 % of
        // the store and exclusion happens AFTER fusion — a k*10 window left almost only telemetry
        // candidates and starved knowledge results (21.6 % of knowledge probes unreachable with
        // their own terms). k*50 with a floor of 500 keeps >= k knowledge candidates even at 98 %
        // telemetry, and a topic filter no longer starves a small topic.
        let over_fetch = if include_telemetry { (k * 3).max(20) } else { (k * 50).max(500) };

        // 1. Embed the query (async).
        let embedding = self.embedder.embed(query).await?;

        // 2 & 3. Run vector search and BM25 search in parallel (both CPU-bound sync operations).
        // Vector search does NOT depend on the query string directly — it only needs
        // the embedded vector. BM25 search operates entirely independently on the raw
        // query string. We run them in parallel on separate OS threads (not tokio tasks)
        // via std::thread::scope to avoid blocking the async runtime.
        //
        // Each lane (vector search, BM25 search) runs on its own OS thread inside a
        // single block_in_place bridge, enabling true parallelism without requiring
        // 'static captures or losing the ability to borrow self. The scope guarantees
        // both threads complete before returning, making error propagation straightforward.
        let query_str = query.to_string();
        let embedding_clone = embedding.clone();

        let (vector_results, fulltext_results) = tokio::task::block_in_place(|| {
            std::thread::scope(|s| {
                let v_handle = s.spawn(|| {
                    self.vector
                        .search(&embedding_clone, over_fetch)
                        .map(|results| results.into_iter().map(|(k, s)| (k, s as f64)).collect())
                });
                let f_handle = s.spawn(|| {
                    self.fulltext
                        .search(&query_str, over_fetch)
                        .map(|results| results.into_iter().map(|(k, s)| (k, s as f64)).collect())
                });
                (
                    v_handle.join().expect("vector lane panicked"),
                    f_handle.join().expect("fulltext lane panicked"),
                )
            })
        });

        let vector_results = vector_results?;
        let fulltext_results = fulltext_results?;

        // 4. RRF fusion — k=60.0 per the original RRF paper (see search.rs module doc).
        let fused = reciprocal_rank_fusion(&[vector_results, fulltext_results], 60.0);

        // 5. Resolve keys to MemoryItems in a single batch read, apply temporal decay,
        // filter by topic visibility.
        let fused_keys: Vec<String> = fused.iter().map(|(k, _)| k.clone()).collect();
        let items_batch = tokio::task::block_in_place(|| self.store.get_items_batch(&fused_keys))?;
        // spec-06 R9/R12: ONE extra read txn per query, zipped in by the same
        // key order as `items_batch` — never a per-item `read_usage` call.
        // Query-path error handling (per spec-06): log and fall back to no
        // usage data (today's decay behaviour) rather than failing the
        // query — unlike the archival path (consolidate.rs Step 3), which
        // fails loudly.
        let usage_batch = tokio::task::block_in_place(|| self.store.read_usage_batch(&fused_keys))
            .unwrap_or_else(|e| {
                tracing::warn!(
                    error = %e,
                    "read_usage_batch failed on the query path; falling back to no usage data"
                );
                vec![None; fused_keys.len()]
            });

        let half_life_days = 29.5; // matches ConsolidateOptions default
        let now = Utc::now();
        let mut results: Vec<(MemoryItem, f64)> = Vec::new();

        for (((_, rrf_score), item_opt), usage_opt) in
            fused.iter().zip(items_batch.iter()).zip(usage_batch.iter())
        {
            if let Some(item) = item_opt {
                // Topic visibility filter: if a topic filter is specified, include only
                // items visible to that topic (Global, exact-Topic match, or Shared list).
                // DEF-053: telemetry is excluded from the ranking unless explicitly asked for.
                if !include_telemetry && crate::telemetry::is_telemetry_key(&item.key) {
                    continue;
                }
                if let Some(t) = topic {
                    let visible = match &item.metadata.scope {
                        crate::types::MemoryScope::Global => true,
                        crate::types::MemoryScope::Topic(s) => s == t || item.metadata.topic == t,
                        crate::types::MemoryScope::Shared(topics) => {
                            item.metadata.topic == t || topics.contains(&t.to_string())
                        }
                    };
                    if !visible {
                        continue;
                    }
                }

                // spec-03 part 2 R5: per-kind half-life plus a floor, so an
                // old-but-true item is ranked low, not erased (was x0.0146 at
                // 180 days, which made it effectively unretrievable).
                // spec-06 R9: the clock and half-life both fold in usage —
                // ranking keeps its floor (archival does not; see
                // consolidate.rs Step 3), so only the *inputs* are shared.
                let (touched, h_eff) =
                    crate::search::decay_inputs(item, usage_opt.as_ref(), half_life_days, now);
                let floor = crate::search::query_decay_floor(item);
                let decay = floor + (1.0 - floor) * temporal_decay_multiplier(touched, h_eff);
                // DEF-066: exact identity-term evidence (key/tags, never content — see
                // query_term_evidence) is not erased by the recency prior. Content-only matches
                // get evidence 0, so spec-06's used-outranks-unused decay order is untouched.
                let evidence = crate::search::query_term_evidence(query, item);
                let effective_decay = decay.max(evidence);
                let final_score = rrf_score * effective_decay;
                results.push((item.clone(), final_score));
            }
        }

        // 6. Sort descending by final score, cap at k.
        results.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        results.truncate(k);

        // spec-04 R3: count only the items actually RETURNED. Counting before
        // the cut would credit candidates nobody ever saw. Reuses the `now`
        // read once above (spec-06 R9: one instant per pass).
        let now = now.timestamp();
        for (item, _score) in &results {
            self.note_surfaced(&item.key, now);
        }

        Ok(results)
    }

    /// Cross-topic graph-expanded retrieval: extract concepts from `query`
    /// (via `crate::graph::extract_concepts`), expand them 1 hop via
    /// `self.graph.expand_query`, append the expansion terms to the
    /// original `query` string, then run the same hybrid fusion as
    /// [`retrieve_semantic`][Self::retrieve_semantic] against the expanded
    /// query — surfacing items from related topics that share
    /// graph-adjacent concepts even without direct lexical/vector overlap
    /// with the original `query`. See `PLAN.md`'s "Retrieval fusion" row
    /// and the workspace `CLAUDE.md`'s cross-topic knowledge-sharing
    /// principle.
    pub async fn retrieve_related(
        &self,
        topic: &str,
        query: &str,
        k: usize,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        // 1. Extract concepts from the raw query (no tags).
        let concepts = crate::graph::extract_concepts(query, &[]);

        // 2. Expand 1 hop in the co-occurrence graph, up to 10 extra terms.
        let expanded_terms = self.graph.expand_query(&concepts, 1, 10);

        // 3. Build an expanded query string by appending graph-adjacent terms.
        let expanded_query = if expanded_terms.is_empty() {
            query.to_string()
        } else {
            format!("{query} {}", expanded_terms.join(" "))
        };

        // 4. Delegate to the hybrid fusion path with NO topic filter so that
        //    items from any topic are candidates (cross-topic retrieval intent).
        //    The `topic` argument is intentionally ignored as a filter here —
        //    we want to surface related items from other topics via graph proximity.
        let _ = topic; // acknowledged: topic filter relaxed for cross-topic retrieval
        self.retrieve_semantic(None, &expanded_query, k).await
    }

    /// Retrieve a single item by exact `key` from the live `ITEMS` table.
    ///
    /// Delegates to [`crate::store::RedbStore::get_item`].
    /// Returns `Ok(None)` for absent, archived, or hard-deleted keys.
    pub async fn get_item(&self, key: &str) -> Result<Option<MemoryItem>> {
        let found = tokio::task::block_in_place(|| self.store.get_item(key))?;
        // spec-04 R4: a direct fetch of an EXISTING item is a read. A miss
        // records nothing — there is no item to attribute the usage to.
        if let Some(item) = &found {
            self.note_read(&item.key, Utc::now().timestamp());
        }
        Ok(found)
    }

    /// The graph's node/edge shape, for tests that assert the graph is a
    /// function of the live items. Returns empty vecs when the graph is off.
    pub fn debug_graph_shape(&self) -> (Vec<String>, Vec<(String, String, u32)>) {
        self.graph.debug_shape()
    }

    /// The live items as (content, tags), for tests that rebuild a graph and
    /// compare it against the incrementally maintained one.
    pub fn debug_live_items(&self) -> Vec<(String, Vec<String>)> {
        let keys =
            tokio::task::block_in_place(|| self.store.list_all_keys()).expect("list_all_keys");
        let items = tokio::task::block_in_place(|| self.store.get_items_batch(&keys))
            .expect("get_items_batch");
        items
            .into_iter()
            .flatten()
            .map(|i| (i.content, i.metadata.tags))
            .collect()
    }

    /// Soft-delete a memory item: move it from `ITEMS` into `ARCHIVE`.
    ///
    /// Delegates to [`crate::store::RedbStore::archive_item`], which
    /// removes the item, all its index entries, and its persisted
    /// `VECTORS` row in one atomic write transaction and inserts an
    /// [`ArchiveEnvelope`] into `ARCHIVE`.
    /// Idempotent: returns `Ok(())` if the key is already absent.
    ///
    /// Also removes the key from the in-memory vector index (best-effort)
    /// so the current session's search stays consistent with the
    /// post-restart rebuild.
    pub async fn archive_item(&self, key: &str) -> Result<()> {
        // spec-05 R6 / C44: capture the item's concepts BEFORE the store moves
        // it to ARCHIVE. `archive_item` takes only a key, and once the item is
        // gone its content is unavailable — so `remove_item` could never know
        // which concepts to decrement. That is precisely how the graph
        // accumulated phantom edges: removal was simply never called from this
        // path.
        let removed = if self.graph_enabled {
            tokio::task::block_in_place(|| self.store.get_item(key))?
        } else {
            None
        };
        tokio::task::block_in_place(|| self.store.archive_item(key))?;
        if let Some(item) = &removed
            && !crate::telemetry::is_telemetry_key(key)
        {
            self.graph.remove_item(&item.content, &item.metadata.tags);
        }
        if let Err(e) = self.vector.remove(key) {
            tracing::warn!(key, error = %e, "failed to remove archived key from vector index");
        }
        Ok(())
    }

    /// Live-store identity and content snapshot (spec-01 Phase 2,
    /// R13b/R13d). Delegates to [`crate::store::RedbStore::stats`]: the
    /// count is read from this instance's live `ITEMS` table and the
    /// directory from the handle that was actually opened — derived, not
    /// echoed from `MemoryConfig`.
    pub async fn store_stats(&self) -> Result<StoreStats> {
        tokio::task::block_in_place(|| self.store.stats())
    }

    /// spec-12: turn a query into entity-graph context — a pure function
    /// (`entity_reader::context_for_query`) over whatever the store's
    /// ENTITY/RELATION tables currently hold. Never touches `ITEMS`, never
    /// participates in ranking: this is the read side of the reader that
    /// `GET /v1/memory/:topic/graph-context` calls.
    ///
    /// An empty or never-loaded graph returns an empty [`GraphContext`]
    /// rather than an error — the reader must work with the feature
    /// The underlying store, for the callers that own a write the service does not wrap
    /// (`entity-graph load`, tests seeding a graph). Read-mostly: the service keeps in-memory
    /// indexes in sync only for the paths it exposes, so a write through this handle must be
    /// followed by `reload_entity_graph`.
    pub fn store(&self) -> &RedbStore {
        &self.store
    }

    /// spec-34: the current in-memory entity-graph snapshot (cheap: one Arc clone).
    #[cfg(feature = "entity-graph")]
    fn entity_snapshot(&self) -> std::sync::Arc<crate::entity_snapshot::EntityGraphSnapshot> {
        match self.entity_snapshot.read() {
            Ok(guard) => std::sync::Arc::clone(&guard),
            Err(poisoned) => std::sync::Arc::clone(&poisoned.into_inner()),
        }
    }

    /// spec-34: re-read the entity graph from the store and swap the snapshot.
    ///
    /// Call after anything that rewrote `ENTITY`/`RELATION` in this process (an `entity-graph load`,
    /// a test that seeds a graph). A load in ANOTHER process is not seen here: the service restarts
    /// after a `load`, and the boot build is the load. Returns the entity count of the new snapshot.
    #[cfg(feature = "entity-graph")]
    pub fn reload_entity_graph(&self) -> Result<usize> {
        let started = std::time::Instant::now();
        #[cfg(feature = "code-index")]
        let (entities, relations) = self.dump_entity_graph_all()?;
        #[cfg(not(feature = "code-index"))]
        let (entities, relations) = self.store.dump_entity_graph()?;
        let n = entities.len();
        let generation = self.entity_snapshot().generation() + 1;
        let ms = started.elapsed().as_millis();
        let snap =
            crate::entity_snapshot::EntityGraphSnapshot::from_dump(entities, relations, generation)
                .with_build_ms(ms);
        match self.entity_snapshot.write() {
            Ok(mut g) => *g = std::sync::Arc::new(snap),
            Err(poisoned) => *poisoned.into_inner() = std::sync::Arc::new(snap),
        }
        tracing::info!(
            entities = n,
            generation,
            ms,
            "entity graph snapshot reloaded"
        );
        Ok(n)
    }

    /// half-built, and "the graph knows nothing" is data, not a failure.
    #[cfg(feature = "entity-graph")]
    pub async fn entity_graph_context(
        &self,
        query: &str,
        k: usize,
        topic: &str,
        mode: crate::entity_graph_nav::ScopeMode,
    ) -> Result<crate::entity_reader::GraphContext> {
        let query = query.to_string();
        let topic = topic.to_string();
        // spec-34: read the in-memory snapshot, not a per-request table dump.
        let snap = self.entity_snapshot();
        tokio::task::block_in_place(|| {
            // DEF-003: `:topic` used to be accepted and ignored. It is applied here, before selection, so the `k`
            // entities the caller gets are the `k` that belong to the topic first — scoping after selection would
            // return fewer than `k` whenever the topic is narrow.
            let cfg = crate::entity_reader::ReaderConfig {
                max_entities: k,
                ..Default::default()
            };
            let all_tokens = snap.corpus_tokens();
            // `ScopeMode::All` keeps EVERY entity (it only reorders: in-topic first) and `context_for_query`
            // re-ranks by a total order that ignores the input order, so the default path needs no scoping
            // pass at all. Measured: that pass cloned 8 627 entities + 14 335 relations per request and cost
            // 54 ms live (7.7 ms with scope=topic) — for an ordering the scorer discards. Topic mode still
            // scopes, because it DROPS entities.
            if mode == crate::entity_graph_nav::ScopeMode::All {
                let toks: Vec<&crate::entity_reader::EntityTokens> = all_tokens.iter().collect();
                return Ok(crate::entity_reader::context_for_query_indexed(
                    &query,
                    snap.corpus_entities(),
                    snap.corpus_relations(),
                    &toks,
                    cfg,
                ));
            }
            let scoped = crate::entity_graph_nav::scope_graph(
                snap.corpus_entities(),
                snap.corpus_relations(),
                &topic,
                mode,
            );
            let toks: Vec<&crate::entity_reader::EntityTokens> = scoped
                .entity_order
                .iter()
                .map(|&i| &all_tokens[i])
                .collect();
            Ok(crate::entity_reader::context_for_query_indexed(
                &query,
                &scoped.entities,
                &scoped.relations,
                &toks,
                cfg,
            ))
        })
    }

    /// DEF-003: see [`MemoryService::entity_graph_scope_counts`].
    #[cfg(feature = "entity-graph")]
    pub async fn entity_graph_scope_counts(
        &self,
        topic: &str,
        _mode: crate::entity_graph_nav::ScopeMode,
    ) -> Result<(usize, usize)> {
        let topic = topic.to_string();
        let snap = self.entity_snapshot();
        tokio::task::block_in_place(|| {
            // The counts only need the prefix test, not the cloned graph `scope_graph` builds.
            let prefix = format!("{}/", topic.trim_end_matches('/'));
            let entities = snap.corpus_entities();
            let in_scope = entities
                .iter()
                .filter(|e| e.items.iter().any(|k| k.starts_with(&prefix)))
                .count();
            Ok((in_scope, entities.len()))
        })
    }

    /// spec-31: a node and its one-hop neighbourhood, by name.
    ///
    /// `Ok(None)` means the entity is not in the graph; an entity with no relations is `Ok(Some(...))` with an empty
    /// neighbourhood, because "unknown" and "isolated" are different answers.
    #[cfg(feature = "entity-graph")]
    pub async fn entity_graph_node(
        &self,
        name: &str,
        depth: u8,
        limit: usize,
    ) -> Result<Option<crate::entity_graph_nav::NodeView>> {
        let name = name.to_string();
        let snap = self.entity_snapshot();
        tokio::task::block_in_place(|| {
            Ok(crate::entity_graph_nav::node_view(
                &name,
                snap.entities(),
                snap.relations(),
                depth,
                limit,
            ))
        })
    }
}
