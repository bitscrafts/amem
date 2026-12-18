// `config` is stored for use by Stage 5 (quantizer recalibration in
// `consolidate()`). `llm_config` is always stored even when the `llm` feature is
// absent so that the struct layout is stable; when the feature is absent the
// field type collapses to `()` (zero-size), but we use `Option<()>` which is 1
// byte — acceptable. We gate the actual LlmConfig type behind `#[cfg]`.
//
// The former `clippy::result_large_err` allowance here is gone: `Error` is now 88
// bytes (boxed `redb::TransactionError`), under the lint's threshold.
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

    /// NEED-021: code-symbol search over the snapshot (pure `code_impact::symbol_search`).
    #[cfg(feature = "code-index")]
    async fn code_symbols(&self, _q: &str, _repo: Option<&str>, _limit: usize) -> Result<crate::code_impact::SymbolSearch> {
        Err(crate::error::Error::Unsupported("code_symbols: no code index".into()))
    }
    /// NEED-021: direct + transitive callers of a code symbol (incoming `calls` edges).
    #[cfg(feature = "code-index")]
    async fn code_callers(&self, _s: &str, _repo: Option<&str>, _depth: u8, _limit: usize) -> Result<Option<crate::code_impact::ImpactReport>> {
        Err(crate::error::Error::Unsupported("code_callers: no code index".into()))
    }

    /// NEED-021: callers of every code symbol defined in one file (`impact_by_file`).
    #[cfg(feature = "code-index")]
    async fn code_file_callers(&self, _repo: &str, _file: &str, _depth: u8, _limit: usize) -> Result<Option<crate::code_impact::ImpactReport>> {
        Err(crate::error::Error::Unsupported("code_file_callers: no code index".into()))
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
