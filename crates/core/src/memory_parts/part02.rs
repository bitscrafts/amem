/// Embedded persistent memory service, combining `redb` storage, hybrid
/// (vector + BM25 + graph-expanded) retrieval, and decay-based
/// consolidation behind a single async API.
///
/// See `PLAN.md`'s "Public API" section for the authoritative method list
/// this type must expose; each method below doc-comments its intended
/// behavior ahead of implementation.
pub struct AgentMemory {
    /// Phase of the semantic index (spec-29 R1.2). `AtomicU8` so a background rebuild can flip it without a lock.
    index_phase: std::sync::atomic::AtomicU8,
    /// Primary redb-backed storage layer (`ITEMS` + all index tables).
    store: RedbStore,
    /// Active vector backend (`HnswBackend` or, with the `qdrant` feature,
    /// `QdrantBackend`) — see the "never bypass this trait" rule on
    /// [`crate::vector::backend::VectorBackend`].
    vector: Box<dyn VectorBackend>,
    /// BM25 full-text index. `Arc`-shared with the background commit task
    /// (see [`spawn_commit_task`]); interior mutability lives inside
    /// `FulltextIndex` itself (writer mutex + atomic commit counter).
    fulltext: Arc<FulltextIndex>,
    /// Keyword co-occurrence graph for query expansion (default OFF since 2026-12-15). `Arc`-shared with
    /// the background commit task. NOT snapshotted to disk: spec-05 R6 removed the snapshot — the graph is
    /// rebuilt from `ITEMS` at startup (see the boot comment in `new_with`).
    graph: Arc<ConceptGraph>,
    /// spec-05: when false the concept graph is neither loaded from disk nor
    /// maintained. See `MemoryConfig::concept_graph_enabled` — nothing reads
    /// the graph in production, so this removes pure cost and changes nothing.
    graph_enabled: bool,
    /// spec-34: the materialised entity graph in memory. Every reader used to call
    /// `dump_entity_graph()` per request (full scan + bincode decode of ENTITY/RELATION);
    /// measured 0.89 s graph-context, 0.76 s graph-lane. Read through `entity_snapshot()`;
    /// swapped whole by `reload_entity_graph()`, never mutated in place.
    #[cfg(feature = "code-index")]
    /// spec-51: the code graph in its own redb, opened alongside the main store.
    code: std::sync::Arc<crate::store::code_store::CodeRedbStore>,
    #[cfg(feature = "entity-graph")]
    entity_snapshot: std::sync::RwLock<std::sync::Arc<crate::entity_snapshot::EntityGraphSnapshot>>,
    /// Active embedding model.
    embedder: Box<dyn Embedder>,
    /// Number of documents indexed into `fulltext` since the last commit.
    /// Incremented by `store_insight`, swapped to zero by whichever party
    /// commits (background task, `flush()`, or `Drop`).
    pending_docs: Arc<AtomicUsize>,
    /// Wakes the background commit task when a new document is pending.
    commit_notify: Arc<tokio::sync::Notify>,
    /// The background commit task itself — batches tantivy commits
    /// (`COMMIT_BATCH_SIZE` docs or `COMMIT_WINDOW`, whichever first) and
    /// snapshots the concept graph after each commit. Aborted on `Drop`
    /// (after a final synchronous flush).
    commit_task: tokio::task::JoinHandle<()>,
    /// spec-04: usage increments accumulated in memory since the last flush,
    /// keyed by item key. A plain `std::sync::Mutex` (not a tokio one): the
    /// critical section is a single `HashMap` insert with no `.await` inside,
    /// so there is nothing for an async mutex to yield on, and the read path
    /// must not become an await point. Flushed by the same background commit
    /// task that batches tantivy commits, and unconditionally on `flush()` and
    /// `Drop`.
    usage_deltas: Arc<std::sync::Mutex<HashMap<String, UsageDelta>>>,
    /// M4: ring of the last [`WRITE_TIMINGS_CAP`] write stage timings (see [`WriteTimings`]).
    write_timings: Arc<std::sync::Mutex<std::collections::VecDeque<WriteTimings>>>,
    /// Configuration this instance was constructed from (retained for
    /// reference — e.g. `consolidate()`'s quantizer-recalibration path
    /// needs to know whether `HnswBackend` or `QdrantBackend` is active,
    /// which `config.vector_backend` encodes).
    config: MemoryConfig,

    /// Optional LLM configuration loaded from `<data_dir>/llm-config.json`
    /// at construction time.  `None` when the file is absent or the `llm`
    /// feature is inactive.  When present, wired into every `consolidate()`
    /// call as the Layer 3 conflict validator.
    #[cfg(feature = "llm")]
    llm_config: Option<crate::llm::LlmConfig>,
}

/// Rebuild the concept graph from the live items (spec-05 R6): the items are the source of truth and the
/// graph is derived, so a rebuild is always correct. Returns the number of items indexed.
fn build_concept_graph(
    store: &crate::store::RedbStore,
    graph: &crate::graph::ConceptGraph,
) -> Result<usize> {
    // F05c (Opus full-codebase review 2026-12-16): writes (ledger rows from store_insight,
    // removes from consolidation) arriving during the ~15 s rebuild are journaled by the graph and
    // replayed onto the new graph at the swap — previously they were discarded with the old graph.
    graph.begin_rebuild();
    let all_keys = store.list_all_keys()?;
    let items = store.get_items_batch(&all_keys)?;
    // O1: telemetry rows stay out of the concept graph (see store_insight).
    let live: Vec<(String, Vec<String>)> = items
        .into_iter()
        .flatten()
        .filter(|item| !crate::telemetry::is_telemetry_key(&item.key))
        .map(|item| (item.content, item.metadata.tags))
        .collect();
    Ok(graph.rebuild_from_items(live.iter().map(|(c, t)| (c.as_str(), t.as_slice()))))
}
impl AgentMemory {
    /// Construct a new [`AgentMemory`], wiring up every subsystem from
    /// `config` and `embedder`.
    ///
    /// This is the **one place** in the crate allowed to match on
    /// [`crate::config::VectorBackendKind`] to decide which
    /// [`VectorBackend`] implementation to construct (see `PLAN.md`'s
    /// "Qdrant-ready vector backend" section) — every other method on this
    /// type, and every other module in the crate, only ever sees
    /// `self.vector` as `&dyn VectorBackend`.
    ///
    /// Also responsible for: opening/creating the `redb` database at
    /// `config.data_dir`, opening/creating the tantivy index, loading (or
    /// creating) the persisted `ConceptGraph`, and verifying
    /// `embedder.dimension() == config.embedding_dim`.
    pub async fn new(config: MemoryConfig, embedder: Box<dyn Embedder>) -> Result<Self> {
        let (memory, _pending) = Self::new_with(config, embedder, false).await?;
        Ok(memory)
    }

    /// Constructs everything EXCEPT the semantic index, which is returned for the caller to rebuild in the background.
    ///
    /// This is spec-29 item 1: the listener can answer `/health` and serve BM25 results while the index builds, instead
    /// of the whole service being down for the length of its own rebuild (measured 2026-12-13: 326 s with the parallel
    /// insert, ~56 minutes before it).
    ///
    /// **Contract**: the write journal is opened here, BEFORE the vectors are read, so a write that lands while the
    /// caller is still setting up cannot be lost when the index is eventually swapped in.
    pub async fn new_deferring_rebuild(
        config: MemoryConfig,
        embedder: Box<dyn Embedder>,
    ) -> Result<(Self, PendingIndexRebuild)> {
        let (memory, pending) = Self::new_with(config, embedder, true).await?;
        let (vectors, concept_graph) = pending.unwrap_or_default();
        Ok((
            memory,
            PendingIndexRebuild {
                vectors,
                concept_graph,
            },
        ))
    }

    /// What the index is doing: `Building` until `rebuild_index` finishes (or immediately `Ready` when built inline).
    pub fn index_phase(&self) -> IndexPhase {
        match self.index_phase.load(std::sync::atomic::Ordering::Relaxed) {
            1 => IndexPhase::Ready,
            _ => IndexPhase::Building,
        }
    }

    /// Rebuilds the semantic index from vectors read at construction. Call from a background task.
    pub async fn rebuild_index(&self, pending: PendingIndexRebuild) -> Result<()> {
        if pending.vectors.is_empty() && !pending.concept_graph {
            self.index_phase
                .store(1, std::sync::atomic::Ordering::Relaxed);
            tracing::info!("index rebuild: nothing to rebuild (empty store)");
            return Ok(());
        }
        if !pending.vectors.is_empty() {
            tokio::task::block_in_place(|| self.vector.rebuild(&pending.vectors))?;
        }
        self.index_phase
            .store(1, std::sync::atomic::Ordering::Relaxed);
        if !pending.vectors.is_empty() {
            tracing::info!(
                vectors = pending.vectors.len(),
                "index rebuild: semantic search is available"
            );
        }
        // NEED-014: the concept graph is rebuilt AFTER the listener is up (it took 103 s on the
        // 42 727-item store and blocked `amem listening` when built in `new_with`).
        if pending.concept_graph {
            let started = std::time::Instant::now();
            let indexed =
                tokio::task::block_in_place(|| build_concept_graph(&self.store, &self.graph))?;
            tracing::info!(
                items = indexed,
                nodes = self.graph.node_count(),
                edges = self.graph.edge_count(),
                elapsed_s = started.elapsed().as_secs(),
                "concept graph rebuilt from live items (spec-05 R6, background)"
            );
        }
        Ok(())
    }

    async fn new_with(
        config: MemoryConfig,
        embedder: Box<dyn Embedder>,
        defer_rebuild: bool,
    ) -> Result<(Self, Option<(Vec<(String, Vec<f32>)>, bool)>)> {
        use crate::config::VectorBackendKind;
        use crate::vector::hnsw_backend::HnswBackend;

        // Validate embedding dimension matches the configured dimension.
        if embedder.dimension() != config.embedding_dim {
            return Err(crate::error::Error::InvalidConfig(format!(
                "embedder dimension {} does not match config.embedding_dim {}",
                embedder.dimension(),
                config.embedding_dim
            )));
        }

        // Create the data directory if it does not exist.
        let data_dir = config.data_dir.clone();
        std::fs::create_dir_all(&data_dir).map_err(|source| crate::error::Error::Io {
            path: data_dir.clone(),
            source,
        })?;

        // Open the redb store (synchronous, run in-place on the current thread).
        let store = tokio::task::block_in_place(|| RedbStore::open(&data_dir))?;

        // Construct the vector backend.
        let vector: Box<dyn VectorBackend> = match &config.vector_backend {
            VectorBackendKind::Hnsw => Box::new(HnswBackend::with_calibration_dir(
                1024,
                config.calibration_sample_size,
                std::path::PathBuf::from(&data_dir),
            )),
            #[cfg(feature = "qdrant")]
            VectorBackendKind::Qdrant { .. } => {
                todo!("QdrantBackend::connect — Stage 2")
            }
        };

        // Rebuild the in-memory HNSW index from the embeddings persisted in
        // the redb VECTORS table, so semantic search survives restarts
        // (without this, retrieval silently degrades to BM25-only after
        // every process restart). Rows with an unexpected dimensionality
        // are skipped with a warning — corrupt/undecodable rows were
        // already skipped (also with a warning) inside
        // `RedbStore::all_vectors`. Startup never aborts on a bad row.
        let mut pending_rebuild: Option<Vec<(String, Vec<f32>)>> = None;
        let mut concept_pending = false;
        // The journal opens BEFORE the snapshot is read: that, and not the rebuild itself, is the window in which a
        // write would otherwise be applied to an index about to be discarded (spec-29 R1.3).
        vector.begin_rebuild();
        let persisted_vectors = tokio::task::block_in_place(|| store.all_vectors())?;
        tracing::info!(
            vectors = persisted_vectors.len(),
            "index rebuild: persisted vectors read from the store"
        );
        if !persisted_vectors.is_empty() {
            let mut valid: Vec<(String, Vec<f32>)> = Vec::with_capacity(persisted_vectors.len());
            for (key, embedding) in persisted_vectors {
                if embedding.len() == config.embedding_dim {
                    valid.push((key, embedding));
                } else {
                    tracing::warn!(
                        key,
                        len = embedding.len(),
                        expected = config.embedding_dim,
                        "skipping persisted vector with unexpected dimensionality"
                    );
                }
            }
            if !valid.is_empty() {
                if defer_rebuild {
                    // Hand the vectors back instead of building: the caller owns the rebuild (and its timing).
                    pending_rebuild = Some(valid);
                } else {
                    tokio::task::block_in_place(|| vector.rebuild(&valid))?;
                }
            }
        }

        // Open or create the tantivy fulltext index.
        let fulltext = Arc::new(FulltextIndex::open_or_create(&data_dir)?);

        // C53: an index created before the `key_terms` field existed cannot be
        // upgraded in place (tantivy schemas are immutable), so `open_or_create`
        // RETIRED the old directory and made an empty one. Repopulate it from
        // `ITEMS` — the source of truth — exactly as the concept graph is
        // rebuilt. Without this the store would silently serve keyword search
        // from an empty index, which is worse than the defect being fixed: the
        // earlier bug made some items unreachable, this would make ALL of them
        // unreachable while still reporting healthy.
        if fulltext.reindex_required() {
            let all_keys = tokio::task::block_in_place(|| store.list_all_keys())?;
            let items = tokio::task::block_in_place(|| store.get_items_batch(&all_keys))?;
            let mut n = 0usize;
            for item in items.into_iter().flatten() {
                fulltext.index_item(&item.key, &item.content, &item.metadata.tags)?;
                n += 1;
            }
            fulltext.commit()?;
            // F06: stamp only after the repopulate is committed (a crash before this leaves the
            // version unstamped, so the next boot repopulates instead of trusting an empty index).
            fulltext.stamp_version();
            tracing::info!(
                items = n,
                "fulltext index rebuilt from live items (register C53: key_terms field added)"
            );
        } else {
            // F06 boot reconciliation: BM25 loses up to 64 documents / 500 ms of writes per
            // ungraceful stop, and nothing compared the index with ITEMS at boot. A deficit is
            // repopulated from the source of truth (correctness, not ranking policy).
            let live_keys = tokio::task::block_in_place(|| store.list_all_keys())?;
            let docs = fulltext.doc_count();
            if docs < live_keys.len() {
                tracing::warn!(
                    docs,
                    live = live_keys.len(),
                    deficit = live_keys.len() - docs,
                    "fulltext deficit at boot — repopulating from ITEMS (BM25 lost documents on an ungraceful stop)"
                );
                let items = tokio::task::block_in_place(|| store.get_items_batch(&live_keys))?;
                let mut n = 0usize;
                for item in items.into_iter().flatten() {
                    fulltext.index_item(&item.key, &item.content, &item.metadata.tags)?;
                    n += 1;
                }
                fulltext.commit()?;
                tracing::info!(items = n, "fulltext reconciled from live items");
            }
        }

        // spec-05 R6: BUILD the concept graph from the live items rather than
        // loading a snapshot.
        //
        // The graph is a *derived* view of `ITEMS`, so the items are the source
        // of truth and a rebuild is always correct — while a loaded snapshot is
        // correct only if every write and removal since it was saved was
        // wired up, which is exactly what failed:
        //
        //   C44 (phantom edges) — `remove_item` was called from no production
        //        path, so archived/merged/evicted items kept their edges.
        //   C46 (missing nodes) — items written while the graph was disabled
        //        were never indexed, so the graph did not know items that exist.
        //
        // Both are *omissions*, so the durable fix is not to chase every call
        // site but to re-derive. Cost is seconds for a store of this size, and
        // it means a re-enable after any disabled window is automatically
        // consistent rather than silently stale.
        //
        // When disabled we build an EMPTY in-memory graph and never persist it:
        // `ConceptGraph::new()` has an empty save path, so `save()` is a no-op,
        // which is what makes the disabled path free without touching every
        // save call site.
        let graph_enabled = config.concept_graph_enabled;
        let graph = Arc::new(ConceptGraph::new());
        if graph_enabled {
            if defer_rebuild {
                // NEED-014: the graph is rebuilt in the background after the listener is up (103 s on the
                // 42 727-item store); a reader gets an empty graph until then (`expand_query` -> []).
                concept_pending = true;
            } else {
                let started = std::time::Instant::now();
                let indexed = tokio::task::block_in_place(|| build_concept_graph(&store, &graph))?;
                tracing::info!(
                    items = indexed,
                    nodes = graph.node_count(),
                    edges = graph.edge_count(),
                    elapsed_s = started.elapsed().as_secs(),
                    "concept graph rebuilt from live items (spec-05 R6)"
                );
            }
        }

        // spec-51: open code.redb and split legacy code rows out of the main store (one time).
        #[cfg(feature = "code-index")]
        let code = open_code_store_and_migrate(&data_dir, &store)?;
        // spec-34: decode the entity graph ONCE, here, so no request pays a table scan.
        #[cfg(feature = "entity-graph")]
        let entity_snapshot = {
            let started = std::time::Instant::now();
            #[cfg(feature = "code-index")]
            let (entities, relations) =
                tokio::task::block_in_place(|| load_entity_graph_merged(&store, &code))?;
            #[cfg(not(feature = "code-index"))]
            let (entities, relations) = tokio::task::block_in_place(|| store.dump_entity_graph())?;
            let n = entities.len();
            let r = relations.len();
            let ms = started.elapsed().as_millis();
            tracing::info!(
                entities = n,
                relations = r,
                ms,
                "entity graph snapshot loaded at boot"
            );
            std::sync::RwLock::new(std::sync::Arc::new(
                crate::entity_snapshot::EntityGraphSnapshot::from_dump(entities, relations, 1)
                    .with_build_ms(ms),
            ))
        };

        // Attempt to load an optional LLM config from the data directory.
        // A missing file is not an error — Layer 3 is simply inactive.
        #[cfg(feature = "llm")]
        let llm_config = crate::llm::LlmConfig::load_from_dir(&data_dir)?;

        // Spawn the background commit task (Phase 3): batches tantivy
        // commits and graph snapshots off the store_insight hot path.
        let pending_docs = Arc::new(AtomicUsize::new(0));
        let commit_notify = Arc::new(tokio::sync::Notify::new());
        let usage_deltas: Arc<std::sync::Mutex<HashMap<String, UsageDelta>>> =
            Arc::new(std::sync::Mutex::new(HashMap::new()));
        let store_handle_for_usage = store.clone();
        let commit_task = spawn_commit_task(
            Arc::clone(&fulltext),
            Arc::clone(&pending_docs),
            Arc::clone(&commit_notify),
            Arc::clone(&usage_deltas),
            store_handle_for_usage.clone(),
        );

        Ok((
            Self {
                index_phase: std::sync::atomic::AtomicU8::new(if defer_rebuild { 0 } else { 1 }),
                graph_enabled,
                #[cfg(feature = "code-index")]
                code,
                #[cfg(feature = "entity-graph")]
                entity_snapshot,
                store,
                vector,
                fulltext,
                graph,
                embedder,
                config,
                pending_docs,
                commit_notify,
                commit_task,
                usage_deltas,
                write_timings: Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new())),
                #[cfg(feature = "llm")]
                llm_config,
            },
            if defer_rebuild && (pending_rebuild.is_some() || concept_pending) {
                Some((pending_rebuild.unwrap_or_default(), concept_pending))
            } else {
                None
            },
        ))
    }
}
