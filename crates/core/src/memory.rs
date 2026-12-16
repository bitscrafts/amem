//! [`AgentMemory`]: the public facade tying every subsystem in this crate
//! together, exactly matching `PLAN.md`'s "Public API" section. This is
//! the primary type both `agent-memory-server` and `agent-memory-mcp`
//! (and, via the `client` feature, other in-workspace Rust code through
//! [`crate::client::AgentMemoryClient`]) are built around.
//!
//! [`MemoryService`] is the trait seam that decouples the REST/MCP layers
//! from the concrete implementation — same discipline as
//! [`crate::vector::VectorBackend`] and [`crate::embedder::Embedder`].
//! Every consumer outside this crate (`agent-memory-server`,
//! `agent-memory-mcp`, `AgentMemoryClient`) holds `Arc<dyn MemoryService>`
//! and never names `AgentMemory` directly.

// `config` is stored for use by Stage 5 (quantizer recalibration in
// `consolidate()`). `llm_config` is always stored even when the `llm` feature is
// absent so that the struct layout is stable; when the feature is absent the
// field type collapses to `()` (zero-size), but we use `Option<()>` which is 1
// byte — acceptable. We gate the actual LlmConfig type behind `#[cfg]`.
//
// The former `clippy::result_large_err` allowance here is gone: `Error` is now 88
// bytes (boxed `redb::TransactionError`), under the lint's threshold.
#![allow(dead_code)]
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use chrono::Utc;

use crate::config::MemoryConfig;
use crate::consolidate::{ConsolidateOptions, ConsolidationReport};
use crate::embedder::Embedder;
use crate::error::Result;
use crate::fulltext::FulltextIndex;
use crate::graph::ConceptGraph;
use crate::store::RedbStore;
use crate::types::{CatalogEntry, MemoryItem, Metadata, UpsertOutcome};
use crate::vector::VectorBackend;

/// Background fulltext commit: commit when this many documents are
/// pending…
const COMMIT_BATCH_SIZE: usize = 64;
/// …or when this much time has elapsed since the first uncommitted
/// document, whichever comes first.
const COMMIT_WINDOW: Duration = Duration::from_millis(500);

// ---------------------------------------------------------------------------
// MemoryService — the public trait seam
// ---------------------------------------------------------------------------

/// Live-store identity and content snapshot (spec-01 Phase 2, R13b/R13d):
/// the payload `GET /v1/health` reports. Every field is **derived from the
/// live store** — the paths from the `redb` handle that was actually
/// opened (canonicalised to an absolute, symlink-resolved form), the count
/// from the live `ITEMS` table — never echoed back from configuration. An
/// echoed config would report the wrong store as confidently as the right
/// one, which is exactly the two-store defect this type exists to expose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreStats {
    /// Canonical absolute path of the data directory the live store was
    /// opened from. `None` when it cannot be resolved (reported as data
    /// by `GET /v1/health`, never a failure).
    pub data_dir: Option<String>,

    /// Canonical absolute path of the `agent-memory.redb` file itself —
    /// the file this handle has open.
    pub db_file: Option<String>,

    /// Number of live (non-archived) items: the row count of the live
    /// store's `ITEMS` table.
    pub live_items: u64,

    /// Register A25 (outage 2026-11-03): the store's redb handle was
    /// re-opened mid-process after a storage I/O error (transient ENOSPC
    /// poisoning). Surfaced by `GET /v1/health` as `store.was_healed` —
    /// the 2026-10-30 outage register's defect 3 ("health green, writes
    /// dead, nobody told") must not repeat even when silently healed.
    pub was_healed: bool,
}

/// Backend-agnostic memory service: the **only** interface that
/// `agent-memory-server`, `agent-memory-mcp`, and
/// `AgentMemoryClient` are permitted to depend on.
///
/// Mirrors [`AgentMemory`]'s entire public API so that:
///
/// - The REST and MCP layers hold `Arc<dyn MemoryService>` (never the
///   concrete type), making them independently testable with mock
///   implementations that don't need a real `redb` database, HNSW index,
///   or tantivy index.
/// - A future remote client ([`crate::client::AgentMemoryClient`]) can
///   implement the same trait, allowing transparent local↔remote switching
///   at startup without changing any handler code.
///
/// **Rule** (same as for [`crate::vector::VectorBackend`]):
/// No module outside `memory.rs` may downcast, pattern-match, or otherwise
/// depend on which concrete type implements this trait. New implementations
/// (mock, remote client, etc.) only need to implement this trait and be
/// wired into the callers' construction code.
#[async_trait::async_trait]
pub trait MemoryService: Send + Sync {
    /// Store (or overwrite) a memory insight. See [`AgentMemory::store_insight`].
    async fn store_insight(&self, key: &str, content: &str, metadata: Metadata) -> Result<()>;

    /// Retrieve up to `limit` items scoped to `topic`, most-recent first.
    /// See [`AgentMemory::retrieve_for_topic`].
    async fn retrieve_for_topic(&self, topic: &str, limit: usize) -> Result<Vec<MemoryItem>>;

    /// Retrieve up to `limit` items tagged with `tag`, most-recent first.
    /// See [`AgentMemory::retrieve_by_tag`].
    async fn retrieve_by_tag(&self, tag: &str, limit: usize) -> Result<Vec<MemoryItem>>;

    /// Hybrid RRF semantic + BM25 search. See [`AgentMemory::retrieve_semantic`].
    async fn retrieve_semantic(
        &self,
        topic: Option<&str>,
        query: &str,
        k: usize,
    ) -> Result<Vec<(MemoryItem, f64)>>;

    /// Graph-expanded cross-topic retrieval. See [`AgentMemory::retrieve_related`].
    async fn retrieve_related(
        &self,
        topic: &str,
        query: &str,
        k: usize,
    ) -> Result<Vec<(MemoryItem, f64)>>;

    /// Retrieve a single memory item by exact `key`.
    ///
    /// Returns `Ok(None)` if the key does not exist in the live `ITEMS`
    /// table (absent, or already archived/hard-deleted).
    async fn get_item(&self, key: &str) -> Result<Option<MemoryItem>>;

    /// Soft-delete a memory item by `key`.
    ///
    /// Moves the item from `ITEMS` (and every index table) into the
    /// `ARCHIVE` table, tagged with the current UTC timestamp.  Returns
    /// `Ok(())` if the key did not exist (idempotent).
    async fn archive_item(&self, key: &str) -> Result<()>;

    /// Run one decay/merge/eviction consolidation pass.
    /// See [`AgentMemory::consolidate`].
    async fn consolidate(&self, opts: ConsolidateOptions) -> Result<ConsolidationReport>;

    /// Catalog all items for a topic: scope-appropriate retrieval with summary
    /// metadata (title, type, filtered tags). See [`AgentMemory::catalog`].
    async fn catalog(&self, topic: &str) -> Result<Vec<CatalogEntry>>;

    /// Upsert (insert or enrich) a memory item: if the key is absent, create;
    /// if present, merge content/tags and maximize importance.
    /// See [`AgentMemory::upsert_insight`].
    async fn upsert_insight(&self, item: MemoryItem) -> Result<UpsertOutcome>;

    /// Semantic search with optional type filter: retrieve matching items
    /// scoped to topic, optionally filtered by `type:*` tag.
    /// See [`AgentMemory::search_with_type`].
    /// spec-04: the stored usage record for `key`, if the item has ever been
    /// surfaced or read. `None` for an untouched item — never a fabricated
    /// zero record.
    async fn usage_for(&self, key: &str) -> Result<Option<crate::types::UsageRecord>>;

    async fn search_with_type(
        &self,
        query: &str,
        topic: &str,
        k: usize,
        type_filter: Option<String>,
    ) -> Result<Vec<(MemoryItem, f64)>>;

    /// Live-store identity and content snapshot for observability
    /// (spec-01 Phase 2, R13b/R13d): `GET /v1/health` reports store
    /// identity **derived from the live store** — the item count read from
    /// the live `ITEMS` table and the directory from the handle that was
    /// actually opened, canonicalised — never config echoed back.
    ///
    /// The default implementation reports
    /// [`crate::error::Error::Unsupported`] so implementors without a
    /// local store (proxies, test doubles) are not forced to fake one; the
    /// health handler renders that as data (`store.available == false`)
    /// and keeps the endpoint at 200 — health is structurally unable to
    /// fail on storage unavailability.
    /// Phase of the semantic index. Defaults to `Ready`: an implementation that does not build an index has nothing
    /// to wait for, and every test double stays valid without a line of change.
    fn index_phase(&self) -> IndexPhase {
        IndexPhase::Ready
    }

    async fn store_stats(&self) -> Result<StoreStats> {
        Err(crate::error::Error::Unsupported(
            "store_stats: this MemoryService has no local store to snapshot".to_string(),
        ))
    }

    /// spec-12: entity-graph context for `query`, at most `k` entities.
    /// See [`AgentMemory::entity_graph_context`].
    ///
    /// Default reports [`crate::error::Error::Unsupported`], mirroring
    /// `store_stats`'s default above, so implementors with no entity graph
    /// (mocks, a future remote client) are not forced to fake one.
    /// `#[cfg]`-gated on the trait itself, not just the default body: the
    /// return type ([`crate::entity_reader::GraphContext`]) only exists
    /// under this feature.
    #[cfg(feature = "entity-graph")]
    async fn entity_graph_context(
        &self,
        _query: &str,
        _k: usize,
        _topic: &str,
        _mode: crate::entity_graph_nav::ScopeMode,
    ) -> Result<crate::entity_reader::GraphContext> {
        Err(crate::error::Error::Unsupported(
            "entity_graph_context: this MemoryService has no entity graph".to_string(),
        ))
    }

    /// DEF-003: `(entities carrying an item under `topic`, entities in the graph)`. Reported beside every scoped answer
    /// so a caller can see whether the topic discriminates at all — `40/40` means `scope=topic` changes nothing.
    #[cfg(feature = "entity-graph")]
    async fn entity_graph_scope_counts(
        &self,
        _topic: &str,
        _mode: crate::entity_graph_nav::ScopeMode,
    ) -> Result<(usize, usize)> {
        Err(crate::error::Error::Unsupported(
            "entity_graph_scope_counts: this MemoryService has no entity graph".to_string(),
        ))
    }

    /// spec-31: a node and its neighbourhood, addressed by name. See [`AgentMemory::entity_graph_node`].
    #[cfg(feature = "entity-graph")]
    async fn entity_graph_node(
        &self,
        _name: &str,
        _depth: u8,
        _limit: usize,
    ) -> Result<Option<crate::entity_graph_nav::NodeView>> {
        Err(crate::error::Error::Unsupported(
            "entity_graph_node: this MemoryService has no entity graph".to_string(),
        ))
    }

    /// spec-31: a shortest path between two entities. See [`AgentMemory::entity_graph_path`].
    #[cfg(feature = "entity-graph")]
    async fn entity_graph_path(
        &self,
        _from: &str,
        _to: &str,
        _max_hops: u8,
        _max_visited: usize,
    ) -> Result<crate::entity_graph_nav::PathView> {
        Err(crate::error::Error::Unsupported(
            "entity_graph_path: this MemoryService has no entity graph".to_string(),
        ))
    }

    /// spec-31: the topics the graph holds. See [`AgentMemory::entity_graph_topics`].
    #[cfg(feature = "entity-graph")]
    async fn entity_graph_topics(&self) -> Result<Vec<crate::entity_graph_nav::TopicEntry>> {
        Err(crate::error::Error::Unsupported(
            "entity_graph_topics: this MemoryService has no entity graph".to_string(),
        ))
    }

    /// OPS-022 / DEF-004: graph size and corpus coverage, split knowledge vs telemetry.
    /// See [`AgentMemory::graph_stats`].
    #[cfg(feature = "entity-graph")]
    async fn graph_stats(&self) -> Result<crate::entity_graph_nav::GraphStats> {
        Err(crate::error::Error::Unsupported(
            "graph_stats: this MemoryService has no entity graph".to_string(),
        ))
    }

    /// spec-33 (F4): the stored code-index facts' hashes for `repo` — `path -> sha256`. The client uses
    /// this to send only the files whose hash changed.
    #[cfg(feature = "code-index")]
    async fn code_files_index(
        &self,
        _repo: &str,
    ) -> Result<(std::collections::BTreeMap<String, String>, u32)> {
        Err(crate::error::Error::Unsupported(
            "code_files_index: this MemoryService has no code index".to_string(),
        ))
    }

    /// Remove every code row a repo owns (repair path, see `RedbStore::purge_code_repo`).
    #[cfg(feature = "code-index")]
    async fn code_purge(&self, _repo: &str) -> Result<usize> {
        Err(crate::error::Error::Unsupported(
            "code_purge: this MemoryService has no code index".to_string(),
        ))
    }

    /// spec-33 (F4): merge the client's facts into `repo`'s code index and rebuild the graph delta.
    ///
    /// Default reports [`crate::error::Error::Unsupported`] like the graph reads above.
    #[cfg(feature = "code-index")]
    async fn code_index_apply(
        &self,
        _repo: &str,
        _updates: Vec<crate::code_index::FileFactsUpdate>,
        _deleted: Vec<String>,
        _digest: Option<&str>,
    ) -> Result<crate::code_index::IndexReport> {
        Err(crate::error::Error::Unsupported(
            "code_index_apply: this MemoryService has no code index".to_string(),
        ))
    }

    /// spec-24: the graph-RAG retrieval lane. See
    /// [`AgentMemory::graph_lane_retrieve`].
    ///
    /// Default reports [`crate::error::Error::Unsupported`], mirroring
    /// `entity_graph_context`'s default above.
    #[cfg(feature = "entity-graph")]
    async fn graph_lane_retrieve(
        &self,
        _query: &str,
        _k: usize,
    ) -> Result<Vec<crate::graph_retrieval::GraphLaneRetrieved>> {
        Err(crate::error::Error::Unsupported(
            "graph_lane_retrieve: this MemoryService has no entity graph".to_string(),
        ))
    }

    /// spec-26: the hop-bounded graph-RAG retrieval lane, with stats. See
    /// [`AgentMemory::graph_lane_retrieve_with`].
    ///
    /// Default reports [`crate::error::Error::Unsupported`], mirroring
    /// `graph_lane_retrieve`'s default above.
    #[cfg(feature = "entity-graph")]
    async fn graph_lane_retrieve_with(
        &self,
        _query: &str,
        _k: usize,
        _lane: crate::graph_retrieval::LaneConfig,
    ) -> Result<GraphLaneOutcome> {
        Err(crate::error::Error::Unsupported(
            "graph_lane_retrieve_with: this MemoryService has no entity graph".to_string(),
        ))
    }
}

/// spec-26 R7: the output of [`AgentMemory::graph_lane_retrieve_with`] —
/// the same ranked, truncated items [`AgentMemory::graph_lane_retrieve`]
/// returns, plus the traversal's [`crate::graph_retrieval::LaneStats`] so a
/// caller can see what the hop-bounded caps did.
#[cfg(feature = "entity-graph")]
#[derive(Debug, Clone)]
pub struct GraphLaneOutcome {
    pub items: Vec<crate::graph_retrieval::GraphLaneRetrieved>,
    pub stats: crate::graph_retrieval::LaneStats,
    /// spec-27: relations matched by their own text and still backed by at
    /// least one live item. Empty unless `LaneConfig::relation_targets`.
    pub relations: Vec<crate::graph_retrieval::MatchedRelation>,
}

/// Embedded persistent memory service, combining `redb` storage, hybrid
/// (vector + BM25 + graph-expanded) retrieval, and decay-based
/// consolidation behind a single async API.
///
/// See `PLAN.md`'s "Public API" section for the authoritative method list
/// this type must expose; each method below doc-comments its intended
/// behavior ahead of implementation.
/// spec-04: one item's pending usage increments, accumulated in memory between
/// flushes. A small counter pair rather than a full `UsageRecord` because the
/// read path must not load the stored record on every query — the record is
/// only read when the batch is flushed.
#[derive(Debug, Clone, Copy, Default)]
struct UsageDelta {
    surfaced: u32,
    read: u32,
    /// Unix seconds of the most recent observed event of either kind.
    last: Option<i64>,
}

/// M4 (Opus full-codebase review 2026-12-16): per-stage timings of one `store_insight` write, in
/// microseconds. `fulltext_us` and `graph_us` INCLUDE the wait for their internal write locks (the
/// writer mutex / the graph's RwLock); a stage whose p95 crosses 5 ms is the cost M4 exists to name.
#[derive(Debug, Clone, Copy, Default, serde::Serialize)]
pub struct WriteTimings {
    pub embed_us: u64,
    pub redb_us: u64,
    pub hnsw_us: u64,
    pub fulltext_us: u64,
    pub graph_us: u64,
    pub total_us: u64,
    /// True for a telemetry row (`workspace/activity/...`), so a table can split the two classes.
    pub telemetry: bool,
}

/// Ring capacity for [`AgentMemory::write_timings`].
pub const WRITE_TIMINGS_CAP: usize = 2048;

/// Vectors read at construction, waiting for a background index rebuild (spec-29 item 1).
///
/// Returned by [`AgentMemory::new_deferring_rebuild`] and handed straight to [`AgentMemory::rebuild_index`]. It exists
/// so the expensive part of starting the service can happen **after** the listener is bound: until then, searches are
/// served by BM25 alone and `/health` says `vector_index: building`.
/// What the semantic index is doing right now — the difference between "up" and "useful".
///
/// Added with spec-29 item 1: once the listener binds before the index is built, `/v1/health` must say which of the two
/// the service is in, or a caller cannot tell a degraded-but-serving instance from a broken one. `Building` means
/// searches are served by BM25 alone and are correct but not semantic; `Ready` means hybrid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexPhase {
    /// The rebuild has not started or is in flight: BM25 answers, vector search does not.
    Building,
    /// The index is populated: hybrid retrieval.
    Ready,
}

impl IndexPhase {
    /// The wire name used by `/v1/health`.
    pub fn as_str(self) -> &'static str {
        match self {
            IndexPhase::Building => "building",
            IndexPhase::Ready => "ready",
        }
    }
}

pub struct PendingIndexRebuild {
    vectors: Vec<(String, Vec<f32>)>,
    /// NEED-014: the concept graph still has to be rebuilt from the live items. When the boot build is
    /// deferred it runs AFTER the listener is up — measured at 103 s on the 42 727-item store, which used to
    /// block `amem listening`.
    concept_graph: bool,
}

impl PendingIndexRebuild {
    /// Number of vectors that will be inserted — so a caller can log what it is about to do before doing it.
    pub fn len(&self) -> usize {
        self.vectors.len()
    }

    /// True when the store had nothing to index (a fresh deployment), so the caller can skip the background task.
    pub fn is_empty(&self) -> bool {
        self.vectors.is_empty() && !self.concept_graph
    }
}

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

        // spec-34: decode the entity graph ONCE, here, so no request pays a table scan.
        #[cfg(feature = "entity-graph")]
        let entity_snapshot = {
            let started = std::time::Instant::now();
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
        use crate::search::{reciprocal_rank_fusion, temporal_decay_multiplier};

        let over_fetch = (k * 3).max(20);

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
                let final_score = rrf_score * decay;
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

    /// spec-31: shortest path between two entities, bounded by hops and by work.
    #[cfg(feature = "entity-graph")]
    pub async fn entity_graph_path(
        &self,
        from: &str,
        to: &str,
        max_hops: u8,
        max_visited: usize,
    ) -> Result<crate::entity_graph_nav::PathView> {
        let (from, to) = (from.to_string(), to.to_string());
        let snap = self.entity_snapshot();
        tokio::task::block_in_place(|| {
            Ok(crate::entity_graph_nav::shortest_path(
                &from,
                &to,
                snap.entities(),
                snap.relations(),
                max_hops,
                max_visited,
            ))
        })
    }

    /// spec-31: the topics present in the graph, derived from the item keys each entity carries.
    #[cfg(feature = "entity-graph")]
    pub async fn entity_graph_topics(&self) -> Result<Vec<crate::entity_graph_nav::TopicEntry>> {
        let snap = self.entity_snapshot();
        tokio::task::block_in_place(|| Ok(crate::entity_graph_nav::topics(snap.corpus_entities())))
    }

    /// OPS-022 (DEF-004): the graph's size and the corpus coverage, knowledge vs telemetry.
    #[cfg(feature = "entity-graph")]
    pub async fn graph_stats(&self) -> Result<crate::entity_graph_nav::GraphStats> {
        use std::collections::HashSet;
        let snap = self.entity_snapshot();
        let entities = snap.entities();
        let relations = snap.relations();
        let mut covered: HashSet<String> = HashSet::new();
        let mut with_items = 0usize;
        for e in entities {
            if !e.items.is_empty() {
                with_items += 1;
            }
            for it in &e.items {
                covered.insert(it.clone());
            }
        }
        let all_keys = tokio::task::block_in_place(|| self.store.list_all_keys())?;
        let (knowledge, telemetry, covered_knowledge) =
            crate::entity_graph_nav::coverage_split(&all_keys, &covered);
        let knowledge_coverage = if knowledge > 0 {
            covered_knowledge as f64 / knowledge as f64
        } else {
            0.0
        };
        Ok(crate::entity_graph_nav::GraphStats {
            entities: entities.len(),
            relations: relations.len(),
            entities_with_items: with_items,
            items_covered: covered.len(),
            live_items: all_keys.len(),
            knowledge_items: knowledge,
            telemetry_items: telemetry,
            knowledge_coverage,
        })
    }

    /// spec-33 (F4): `path -> sha256` for one repo's stored facts — what the client diffs against.
    /// spec-33 (F4): `path -> sha256` for one repo's stored facts, plus the OLDEST extractor version among
    /// those facts (DEF-022): a client whose extractor differs from that re-parses every file, because a
    /// parser change does not change the bytes the sha256 is computed over.
    #[cfg(feature = "code-index")]
    pub async fn code_files_index(
        &self,
        repo: &str,
    ) -> Result<(std::collections::BTreeMap<String, String>, u32)> {
        let repo = repo.to_string();
        tokio::task::block_in_place(|| {
            let states = self.store.code_files_for_repo(&repo)?;
            let oldest = states
                .values()
                .map(|s| s.extractor)
                .min()
                .unwrap_or(crate::code_index::EXTRACTOR_VERSION);
            let map = states
                .into_iter()
                .map(|(path, st)| (path, st.sha256))
                .collect();
            Ok((map, oldest))
        })
    }

    /// Remove every code row one repo owns and reload the snapshot (repair path for lost ownership).
    #[cfg(feature = "code-index")]
    pub async fn code_purge(&self, repo: &str) -> Result<usize> {
        let repo = repo.to_string();
        let n = tokio::task::block_in_place(|| self.store.purge_code_repo(&repo))?;
        let _ = self.reload_entity_graph();
        Ok(n)
    }

    /// spec-33 (F4): apply a client's facts and swap the in-memory graph so the next read sees them.
    #[cfg(feature = "code-index")]
    pub async fn code_index_apply(
        &self,
        repo: &str,
        updates: Vec<crate::code_index::FileFactsUpdate>,
        deleted: Vec<String>,
        digest: Option<&str>,
    ) -> Result<crate::code_index::IndexReport> {
        let repo = repo.to_string();
        let report = tokio::task::block_in_place(|| {
            // F07d (Opus full-codebase review 2026-12-16): two concurrent POSTs for one repo each
            // computed their delta against the same stale state. Code applies are serialized (the
            // work is sync inside block_in_place, so a process-wide std Mutex is enough).
            static CODE_APPLY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let _guard = CODE_APPLY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            crate::code_index::apply_file_facts_digest(
                &self.store,
                &repo,
                &updates,
                &deleted,
                digest,
            )
        })?;
        // Nothing written (same tree, same extractor) means the snapshot and the mentions bridge are
        // already right: a warm run that reloaded 13k entities twice and rebuilt the bridge cost ~350 ms
        // of the 455 ms a no-op POST took (measured 2026-12-16).
        if report.skipped_write {
            return Ok(report);
        }
        // The graph changed: reload so the readers (including navigation) answer from the new snapshot.
        let _ = self.reload_entity_graph();
        // NEED-010: rebuild the `mentions` bridge from the fresh snapshot (corpus entity <-> code symbol).
        {
            let snap = self.entity_snapshot();
            let code_symbols: Vec<crate::entity_graph::EntityRecord> = snap
                .entities()
                .iter()
                .filter(|e| e.entity_type == "CODE_SYMBOL")
                .cloned()
                .collect();
            let edges = crate::code_index::mentions_for(snap.corpus_entities(), &code_symbols);
            self.store.replace_mentions(&edges)?;
            let _ = self.reload_entity_graph();
        }
        Ok(report)
    }

    /// spec-24: the graph-RAG retrieval lane. Walks the `.items` field every
    /// entity already carries (see `crate::graph_retrieval`'s module doc) to
    /// return ITEMS, not just entity descriptions — the missing edge that
    /// kept the graph structurally outside ranking (`graph_context.rs`'s own
    /// module doc). This is a pure ADDITION: it never touches `search.rs` or
    /// any BM25/vector query, so a caller's base retrieval is unaffected
    /// whether or not this method is ever invoked (R2).
    ///
    /// spec-26: kept at its original signature, delegating to
    /// [`Self::graph_lane_retrieve_with`] with `hops = 1` — today's
    /// behaviour, byte for byte.
    #[cfg(feature = "entity-graph")]
    pub async fn graph_lane_retrieve(
        &self,
        query: &str,
        k: usize,
    ) -> Result<Vec<crate::graph_retrieval::GraphLaneRetrieved>> {
        let outcome = self
            .graph_lane_retrieve_with(
                query,
                k,
                crate::graph_retrieval::LaneConfig {
                    hops: 1,
                    ..crate::graph_retrieval::LaneConfig::default()
                },
            )
            .await?;
        Ok(outcome.items)
    }

    /// spec-26: the hop-bounded graph-RAG retrieval lane, with the traversal
    /// stats ([`crate::graph_retrieval::LaneStats`]) a caller needs to know
    /// what was capped. Same store -> items -> rank -> truncate flow as
    /// [`Self::graph_lane_retrieve`], over
    /// [`crate::graph_retrieval::graph_lane_items_with`] instead of the
    /// fixed one-hop [`crate::graph_retrieval::graph_lane_items`].
    ///
    /// Fail-open, matching [`entity_graph_context`][Self::entity_graph_context]'s
    /// precedent: an empty/unloaded graph, a query matching no entity, or an
    /// entity whose `.items` no longer resolve (archived/evicted keys are
    /// silently skipped, never surfaced as an error) all return
    /// `Ok(GraphLaneOutcome { items: vec![], .. })` rather than an error —
    /// "the graph found nothing here" is data, not a failure. An
    /// out-of-range `hops` is the one input this method DOES reject, as
    /// `Error::InvalidConfig` (mapped to HTTP 400 by the route).
    #[cfg(feature = "entity-graph")]
    pub async fn graph_lane_retrieve_with(
        &self,
        query: &str,
        k: usize,
        lane: crate::graph_retrieval::LaneConfig,
    ) -> Result<GraphLaneOutcome> {
        let query = query.to_string();
        let snap = self.entity_snapshot();
        tokio::task::block_in_place(|| {
            let (entities, relations) = (snap.corpus_entities(), snap.corpus_relations());
            let toks: Vec<&crate::entity_reader::EntityTokens> =
                snap.corpus_tokens().iter().collect();
            let (candidates, mut stats, matched_relations) =
                crate::graph_retrieval::graph_lane_run_indexed_with(
                    &query,
                    entities,
                    relations,
                    &toks,
                    crate::graph_retrieval::PrebuiltIndex {
                        adj: Some(snap.corpus_adjacency()),
                        by_key: Some(snap.corpus_by_key()),
                    },
                    crate::entity_reader::ReaderConfig::default(),
                    lane,
                )
                .map_err(|e| crate::error::Error::InvalidConfig(e.to_string()))?;

            let mut retrieved = Vec::with_capacity(candidates.len());
            for c in candidates {
                // An entity's `.items` can name a key that has since been
                // archived or evicted; that candidate is skipped, never an
                // error (see this method's fail-open contract above).
                if let Some(item) = self.store.get_item(&c.key)? {
                    retrieved.push(crate::graph_retrieval::GraphLaneRetrieved {
                        item,
                        matched_entities: c.matched_entities,
                        entity_count: c.entity_count,
                        hop: c.hop,
                        seed_count: c.seed_count,
                        path: c.path,
                        via_relations: c.via_relations,
                        relation_count: c.relation_count,
                    });
                }
            }

            // spec-27 R3: a matched relation none of whose items resolves is
            // dropped and counted — "the graph knows it but cannot prove it".
            let mut relations = Vec::with_capacity(matched_relations.len());
            for m in matched_relations {
                let mut live = false;
                for key in &m.evidence_items {
                    if self.store.get_item(key)?.is_some() {
                        live = true;
                        break;
                    }
                }
                if live {
                    relations.push(m);
                } else {
                    stats.relations.no_live_evidence += 1;
                }
            }

            let mut ranked = crate::graph_retrieval::rank_retrieved(retrieved);
            ranked.truncate(k);
            Ok(GraphLaneOutcome {
                items: ranked,
                stats,
                relations,
            })
        })
    }

    /// Read-only census of the `ARCHIVE` table (register C77).
    ///
    /// Exposed because the numbers it reports were previously **unobtainable**:
    /// `ArchiveEnvelope` is private and no method surfaced its timestamp, so
    /// nothing could say how many archived rows exist, how old they are, or how
    /// many keys sit in BOTH `ITEMS` and `ARCHIVE` — the precondition for C77's
    /// silent overwrite. spec-08's E0 requires exactly this census before any
    /// eviction work is considered safe, and an eviction decision made without it
    /// would be a claim about a population nobody has counted.
    ///
    /// Read-only by construction: it opens a read transaction and never writes.
    pub async fn archive_census(&self) -> Result<crate::store::ArchiveCensus> {
        tokio::task::block_in_place(|| self.store.archive_census())
    }

    /// spec-08 R8: read-only fetch of one archived body (without its
    /// `archived_at` timestamp — see [`crate::store::RedbStore::get_archived`]
    /// for the full envelope). Lets an operator read any body eviction has
    /// not yet reached, since spec-08 deliberately does not build a
    /// retrieval mode over `ARCHIVE` (see the spec's "Reach the archive —
    /// not built" note).
    pub async fn get_archived(&self, key: &str) -> Result<Option<MemoryItem>> {
        let key = key.to_string();
        tokio::task::block_in_place(|| Ok(self.store.get_archived(&key)?.map(|(item, _)| item)))
    }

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

    /// Semantic search with optional type filter. Over-fetches k*4 results
    /// from retrieve_semantic, then post-filters by type tag if specified,
    /// truncating to k.
    pub async fn search_with_type(
        &self,
        query: &str,
        topic: &str,
        k: usize,
        type_filter: Option<String>,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        match type_filter {
            None => {
                // No filter: return semantic results as-is
                self.retrieve_semantic(Some(topic), query, k).await
            }
            Some(type_val) => {
                // Over-fetch to account for filtering
                let over_fetch = k.saturating_mul(4);
                let results = self
                    .retrieve_semantic(Some(topic), query, over_fetch)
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
                "clusters_found={} attempted={} written={} declined={} call_failures={} \
                 unparseable={} rejected_citations={} rejected_depth={} rejected_content={} \
                 write_failures={} skipped_existing={} clusters_deferred={} \
                 concepts_too_common={} clusters_overlapping={} malformed_depth={}",
                report.clusters_found,
                report.attempted,
                report.written,
                report.declined,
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

// ---------------------------------------------------------------------------
// MemoryService blanket impl for AgentMemory
// ---------------------------------------------------------------------------

/// [`AgentMemory`] is the canonical [`MemoryService`] implementation.
/// All method bodies delegate directly to the inherent methods above so
/// there is a single implementation to update as stages are completed.
#[async_trait::async_trait]
impl MemoryService for AgentMemory {
    #[cfg(feature = "code-index")]
    async fn code_files_index(
        &self,
        repo: &str,
    ) -> Result<(std::collections::BTreeMap<String, String>, u32)> {
        AgentMemory::code_files_index(self, repo).await
    }

    #[cfg(feature = "code-index")]
    async fn code_purge(&self, repo: &str) -> Result<usize> {
        AgentMemory::code_purge(self, repo).await
    }

    #[cfg(feature = "code-index")]
    async fn code_index_apply(
        &self,
        repo: &str,
        updates: Vec<crate::code_index::FileFactsUpdate>,
        deleted: Vec<String>,
        digest: Option<&str>,
    ) -> Result<crate::code_index::IndexReport> {
        AgentMemory::code_index_apply(self, repo, updates, deleted, digest).await
    }

    async fn store_insight(&self, key: &str, content: &str, metadata: Metadata) -> Result<()> {
        AgentMemory::store_insight(self, key, content, metadata).await
    }

    async fn retrieve_for_topic(&self, topic: &str, limit: usize) -> Result<Vec<MemoryItem>> {
        AgentMemory::retrieve_for_topic(self, topic, limit).await
    }

    async fn retrieve_by_tag(&self, tag: &str, limit: usize) -> Result<Vec<MemoryItem>> {
        AgentMemory::retrieve_by_tag(self, tag, limit).await
    }

    async fn retrieve_semantic(
        &self,
        topic: Option<&str>,
        query: &str,
        k: usize,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        AgentMemory::retrieve_semantic(self, topic, query, k).await
    }

    async fn retrieve_related(
        &self,
        topic: &str,
        query: &str,
        k: usize,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        AgentMemory::retrieve_related(self, topic, query, k).await
    }

    async fn get_item(&self, key: &str) -> Result<Option<MemoryItem>> {
        AgentMemory::get_item(self, key).await
    }

    async fn archive_item(&self, key: &str) -> Result<()> {
        AgentMemory::archive_item(self, key).await
    }

    async fn consolidate(&self, opts: ConsolidateOptions) -> Result<ConsolidationReport> {
        AgentMemory::consolidate(self, opts).await
    }

    async fn catalog(&self, topic: &str) -> Result<Vec<CatalogEntry>> {
        AgentMemory::catalog(self, topic).await
    }

    async fn upsert_insight(&self, item: MemoryItem) -> Result<UpsertOutcome> {
        AgentMemory::upsert_insight(self, item).await
    }

    async fn usage_for(&self, key: &str) -> Result<Option<crate::types::UsageRecord>> {
        AgentMemory::usage_for(self, key).await
    }

    async fn search_with_type(
        &self,
        query: &str,
        topic: &str,
        k: usize,
        type_filter: Option<String>,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        AgentMemory::search_with_type(self, query, topic, k, type_filter).await
    }

    fn index_phase(&self) -> IndexPhase {
        AgentMemory::index_phase(self)
    }

    async fn store_stats(&self) -> Result<StoreStats> {
        AgentMemory::store_stats(self).await
    }

    #[cfg(feature = "entity-graph")]
    async fn entity_graph_context(
        &self,
        query: &str,
        k: usize,
        topic: &str,
        mode: crate::entity_graph_nav::ScopeMode,
    ) -> Result<crate::entity_reader::GraphContext> {
        AgentMemory::entity_graph_context(self, query, k, topic, mode).await
    }

    #[cfg(feature = "entity-graph")]
    async fn graph_lane_retrieve(
        &self,
        query: &str,
        k: usize,
    ) -> Result<Vec<crate::graph_retrieval::GraphLaneRetrieved>> {
        AgentMemory::graph_lane_retrieve(self, query, k).await
    }

    #[cfg(feature = "entity-graph")]
    async fn entity_graph_scope_counts(
        &self,
        topic: &str,
        mode: crate::entity_graph_nav::ScopeMode,
    ) -> Result<(usize, usize)> {
        AgentMemory::entity_graph_scope_counts(self, topic, mode).await
    }

    #[cfg(feature = "entity-graph")]
    async fn entity_graph_node(
        &self,
        name: &str,
        depth: u8,
        limit: usize,
    ) -> Result<Option<crate::entity_graph_nav::NodeView>> {
        AgentMemory::entity_graph_node(self, name, depth, limit).await
    }

    #[cfg(feature = "entity-graph")]
    async fn entity_graph_path(
        &self,
        from: &str,
        to: &str,
        max_hops: u8,
        max_visited: usize,
    ) -> Result<crate::entity_graph_nav::PathView> {
        AgentMemory::entity_graph_path(self, from, to, max_hops, max_visited).await
    }

    #[cfg(feature = "entity-graph")]
    async fn entity_graph_topics(&self) -> Result<Vec<crate::entity_graph_nav::TopicEntry>> {
        AgentMemory::entity_graph_topics(self).await
    }

    #[cfg(feature = "entity-graph")]
    async fn graph_stats(&self) -> Result<crate::entity_graph_nav::GraphStats> {
        AgentMemory::graph_stats(self).await
    }

    #[cfg(feature = "entity-graph")]
    async fn graph_lane_retrieve_with(
        &self,
        query: &str,
        k: usize,
        lane: crate::graph_retrieval::LaneConfig,
    ) -> Result<GraphLaneOutcome> {
        AgentMemory::graph_lane_retrieve_with(self, query, k, lane).await
    }
}

#[cfg(test)]
mod usage_flush_tests {
    use super::{UsageDelta, merge_usage_deltas_back};

    /// O2 (Opus full-codebase review 2026-12-16): a failed flush must merge the taken deltas back
    /// into the pending map (summing counts, keeping the newest timestamp) so no usage is lost and a
    /// concurrent note that arrived while the flush was in flight is preserved.
    #[test]
    fn merge_back_sums_counts_and_keeps_the_newest_timestamp() {
        let deltas = std::sync::Mutex::new(std::collections::HashMap::new());
        {
            let mut g = deltas.lock().unwrap();
            g.insert(
                "k1".to_string(),
                UsageDelta {
                    surfaced: 1,
                    read: 0,
                    last: Some(200),
                },
            );
        }
        let mut taken = std::collections::HashMap::new();
        taken.insert(
            "k1".to_string(),
            UsageDelta {
                surfaced: 2,
                read: 3,
                last: Some(100),
            },
        );
        taken.insert(
            "k2".to_string(),
            UsageDelta {
                surfaced: 4,
                read: 0,
                last: Some(50),
            },
        );
        merge_usage_deltas_back(&deltas, taken);
        let g = deltas.lock().unwrap();
        let k1 = &g["k1"];
        assert_eq!(
            (k1.surfaced, k1.read),
            (3, 3),
            "counts sum with what arrived during the flush"
        );
        assert_eq!(k1.last, Some(200), "the newest timestamp wins");
        let k2 = &g["k2"];
        assert_eq!((k2.surfaced, k2.read, k2.last), (4, 0, Some(50)));
    }
}
