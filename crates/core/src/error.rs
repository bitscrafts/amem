//! Unified error type for `agent-memory-core`.
//!
//! Every fallible operation in this crate returns [`Result<T>`], a type
//! alias over [`Error`]. Variants map 1:1 onto the subsystems described in
//! `PLAN.md`'s architecture table (storage, vector, fulltext, embedding,
//! serialization) plus two cross-cutting variants (`NotFound`,
//! `InvalidConfig`) used by `memory.rs` and `config.rs`.

use std::path::PathBuf;

/// Crate-wide result alias. Prefer this over `std::result::Result` in all
/// public function signatures in this crate.
pub type Result<T> = std::result::Result<T, Error>;

/// Errors that can occur anywhere in `agent-memory-core`.
///
/// Each variant wraps (or documents) the underlying library error so
/// callers get a useful `Display` message without needing to know which
/// storage/vector/fulltext backend is active.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    // NOTE: redb 2.x exposes several distinct error enums rather than one
    // umbrella type (unlike e.g. `std::io::Error`). We map each one we
    // expect to encounter individually below via `#[from]` so `?` works
    // ergonomically inside `store/redb_store.rs`.
    // TODO(verify): confirm this is the full set of redb 2.x error types
    // actually returned by the `Database`/`WriteTransaction`/`Table` APIs
    // we end up calling; add/remove variants as needed once redb_store.rs
    // bodies are implemented.
    /// A `redb::DatabaseError` surfaced specifically from `Database::open`
    /// / `Database::create`, kept distinct from generic table/transaction
    /// errors so callers can distinguish "can't open the file at all" from
    /// "opened fine, but this operation failed".
    #[error("storage (redb) database error: {0}")]
    StorageDatabase(#[from] redb::DatabaseError),

    /// A `redb::TransactionError`.
    ///
    /// **Boxed on purpose.** This one variant is why the whole [`Error`] enum was
    /// 160 bytes wide: `redb::TransactionError` measures 160 bytes on this redb
    /// (2.6.3), while every other payload here is 8–88 (`tantivy` 56, `TableError`
    /// 88, `String`/`PathBuf` 24, `bincode`/`serde_json`/`io::Error` 8). A
    /// 160-byte error in every `Result` inflates every fallible call site and
    /// closure, which clippy reports as `result_large_err` — twelve sites across
    /// `consolidate.rs` and `server::main`, previously suppressed rather than
    /// fixed. Boxing this single payload drops `Error` to 88 bytes, which is why
    /// those warnings disappear; measured with `std::mem::size_of`, not assumed.
    ///
    /// `#[from]` is deliberately **not** used here: the derive would generate
    /// `From<Box<redb::TransactionError>>`, but a `?` at a call site holds a
    /// `redb::TransactionError`, so what it needs is
    /// `From<redb::TransactionError>`. That impl is written by hand below.
    #[error("storage (redb) transaction error: {0}")]
    StorageTransaction(Box<redb::TransactionError>),

    /// A `redb::TableError`.
    #[error("storage (redb) table error: {0}")]
    StorageTable(#[from] redb::TableError),

    /// A `redb::CommitError`.
    #[error("storage (redb) commit error: {0}")]
    StorageCommit(#[from] redb::CommitError),

    /// A `redb::StorageError` (low-level page/IO error).
    #[error("storage (redb) low-level storage error: {0}")]
    StorageLowLevel(#[from] redb::StorageError),

    /// An error from the active [`crate::vector::VectorBackend`]
    /// implementation (either `HnswBackend` or, with the `qdrant` feature,
    /// `QdrantBackend`). Kept as a `String` rather than nesting concrete
    /// backend error types, since `VectorBackend` is the seam every other
    /// module depends on and must stay backend-agnostic.
    #[error("vector backend error: {0}")]
    Vector(String),

    /// A `tantivy` index/query/writer error from `fulltext.rs`.
    #[error("fulltext (tantivy) error: {0}")]
    Fulltext(#[from] tantivy::TantivyError),

    /// A `tantivy` query-parser error, kept distinct from generic
    /// `TantivyError` so `search()` callers can tell a malformed query
    /// string apart from an index/IO failure.
    #[error("fulltext (tantivy) query parse error: {0}")]
    FulltextQueryParse(#[from] tantivy::query::QueryParserError),

    /// An error produced by an [`crate::embedder::Embedder`] implementation
    /// (e.g. ONNX runtime failure in `FastEmbedEmbedder`, dimension
    /// mismatch). Kept as a `String` for the same reason as `Vector`.
    #[error("embedding error: {0}")]
    Embedding(String),

    /// A `bincode` (de)serialization failure — used for all values stored
    /// in `redb` tables (`ITEMS`, `VECTORS`, `PENDING_VECTORS`, `ARCHIVE`,
    /// `META`).
    #[error("serialization error: {0}")]
    Serialization(#[from] bincode::Error),

    /// A `serde_json` (de)serialization failure — used for REST/MCP
    /// payloads and `MemoryScope`'s custom JSON shape.
    #[error("json serialization error: {0}")]
    Json(#[from] serde_json::Error),

    /// Requested item key does not exist (in `ITEMS`, or was archived /
    /// hard-deleted already).
    #[error("memory item not found: {0}")]
    NotFound(String),

    /// `MemoryConfig` (or a `VectorBackendKind` variant's fields) failed
    /// validation — e.g. `embedding_dim == 0`, empty `data_dir`, or an
    /// empty Qdrant `collection` name.
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),

    /// An HTTP client error from [`crate::client::AgentMemoryClient`]
    /// (network failure, non-2xx response, deserialization failure). Only
    /// compiled with the `client` feature (see `Cargo.toml`).
    #[cfg(feature = "client")]
    #[error("http client error: {0}")]
    Http(String),

    /// An error from the optional Ollama LLM client used by Layer 3
    /// conflict validation.  Only compiled with the `llm` feature.
    #[cfg(feature = "llm")]
    #[error("llm client error: {0}")]
    LlmClient(String),

    /// Filesystem error not otherwise covered above (e.g. `create_dir_all`
    /// failures for `data_dir` or the tantivy index directory).
    #[error("io error at {path}: {source}")]
    Io {
        /// Path the failing filesystem operation targeted.
        path: PathBuf,
        /// Underlying `std::io::Error`.
        #[source]
        source: std::io::Error,
    },

    /// The Layer 3 conflict validator was asked to judge at least one
    /// candidate pair and returned **no verdict for any of them** — every
    /// call failed, or every response was unparseable. (Register C22.)
    ///
    /// This is a hard failure, not "nothing to do": a successful LLM call
    /// always yields a verdict, even when that verdict is
    /// `is_real_conflict == false`, so zero verdicts from a non-empty
    /// candidate set means the validator did not work. Before this variant
    /// existed the same state was reported as `conflicts_validated = 0` with
    /// HTTP 200 and cron exit 0 — indistinguishable from a clean night.
    ///
    /// Only compiled with the `llm` feature.
    #[cfg(feature = "llm")]
    #[error(
        "llm validation produced zero verdicts for {pairs_sent} candidate pair(s) \
         ({detail})"
    )]
    ValidationFailed {
        /// Number of candidate pairs the validator was asked to judge.
        pairs_sent: usize,
        /// Per-class failure counts, e.g. `call_failures=12 unparseable=15`.
        detail: String,
    },

    /// The operation is not implemented by this
    /// [`crate::memory::MemoryService`] implementation. Used by the trait's
    /// default `store_stats` method: implementors without a local store
    /// (e.g. the remote proxy client [`crate::client::AgentMemoryClient`],
    /// or test doubles) have nothing to snapshot. `GET /v1/health` renders
    /// this as data (`store.available == false`), never as a failed
    /// endpoint (spec-01 Phase 2, R13b).
    #[error("unsupported operation: {0}")]
    Unsupported(String),

    /// A [`crate::memory::AgentMemory::run_synthesis`] pass attempted at
    /// least one cluster and wrote zero syntheses (register C39 stage 6,
    /// spec-07 R11). Not feature-gated: the mechanism it guards
    /// ([`crate::synthesis`]) is always compiled.
    ///
    /// Mirrors the C22 rationale (see [`Error::ValidationFailed`]): a
    /// non-empty attempt set that produces no output is a signal a human
    /// should see, not a quiet zero. Declines count toward "produced
    /// nothing" too — a night on which the model declines every cluster is
    /// exactly the failure mode this variant exists to surface, not a clean
    /// run with `written = 0`.
    #[error("synthesis attempted {attempted} cluster(s) and wrote none ({detail})")]
    SynthesisFailed {
        /// Number of clusters a synthesiser call was actually made for.
        attempted: usize,
        /// Every `SynthesisReport` counter as `name=value` pairs.
        detail: String,
    },

    /// A [`crate::memory::AgentMemory::run_eviction`] pass attempted at
    /// least one condensation and evicted zero bodies (spec-08 R11). Not
    /// feature-gated: eviction's mechanism ([`crate::condense`]) is always
    /// compiled.
    ///
    /// Mirrors the C22 / [`Error::SynthesisFailed`] rationale: a non-empty
    /// attempt set that evicted nothing is a signal a human should see, not
    /// a quiet zero — every archived body the run tried to condense is
    /// still archived and un-evicted when this fires.
    #[error("eviction attempted {attempted} candidate(s) and evicted none ({detail})")]
    EvictionFailed {
        /// Number of archived candidates a condensation write was actually
        /// attempted for.
        attempted: usize,
        /// Every `EvictionReport` counter as `name=value` pairs.
        detail: String,
    },
}

impl From<redb::TransactionError> for Error {
    /// The hand-written replacement for the `#[from]` that
    /// [`Error::StorageTransaction`] cannot use, because it boxes its payload.
    ///
    /// This is what keeps `?` working at every redb call site: a
    /// `Result<_, redb::TransactionError>` inside a function returning
    /// `Result<_, Error>` converts through this impl. Without it the box would
    /// break `?` in `store/redb_store.rs`.
    fn from(e: redb::TransactionError) -> Self {
        Error::StorageTransaction(Box::new(e))
    }
}
