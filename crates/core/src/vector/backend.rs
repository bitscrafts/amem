//! [`VectorBackend`]: the seam that makes swapping the embedded HNSW index
//! for a remote Qdrant collection a configuration change, not a code
//! change.
//!
//! Quoting `PLAN.md`'s "Qdrant-ready vector backend" section verbatim
//! (this is the authoritative design decision this trait encodes):
//!
//! > `vector/backend.rs` defines `VectorBackend`, the only interface the
//! > rest of the crate is allowed to depend on... `AgentMemory::new`
//! > matches on [`crate::config::VectorBackendKind`] **once**, at
//! > construction, and stores a `Box<dyn VectorBackend>`. Every other
//! > module (`search.rs`, `consolidate.rs`, REST/MCP handlers) only ever
//! > sees the trait object — never the concrete type.
//!
//! **No module outside `vector/` may `match` on, downcast, or otherwise
//! depend on which concrete type implements this trait.** New backends
//! (e.g. a future `pgvector` implementation) only need to implement this
//! trait and be wired into `AgentMemory::new`'s single match statement in
//! `memory.rs` — no other file changes.

use crate::error::Result;

/// Backend-agnostic approximate nearest-neighbour vector index.
///
/// Implemented by [`crate::vector::hnsw_backend::HnswBackend`] (always
/// compiled, embedded, default) and
/// [`crate::vector::qdrant_backend::QdrantBackend`] (feature-gated,
/// remote). All methods are synchronous in this trait's signature even
/// though `QdrantBackend`'s underlying client is async — `QdrantBackend`'s
/// implementation is responsible for bridging (e.g. `tokio::runtime::
/// Handle::block_on`, or by only being called from within
/// `tokio::task::spawn_blocking` at the `memory.rs` call site; decide
/// during implementation and document the choice on `QdrantBackend`).
pub trait VectorBackend: Send + Sync {
    /// Insert or update the embedding for `key`. Overwrites any existing
    /// embedding previously stored under the same key.
    fn insert(&self, key: &str, embedding: &[f32]) -> Result<()>;

    /// Remove the embedding for `key`, if present. A no-op (not an error)
    /// if `key` was never inserted.
    fn remove(&self, key: &str) -> Result<()>;

    /// Return up to `k` nearest neighbours to `query`, as
    /// `(key, similarity_score)` pairs sorted by descending similarity.
    /// Exact similarity metric (cosine, dot product, etc.) is a backend
    /// implementation detail — callers in `search.rs` treat scores as
    /// "higher is more relevant" only.
    fn search(&self, query: &[f32], k: usize) -> Result<Vec<(String, f32)>>;

    /// Rebuild the entire index from scratch given the full `(key,
    /// embedding)` corpus, discarding any prior state (including
    /// soft-deletes). Used by `consolidate.rs` after bulk archive/evict
    /// passes to compact the index, and by
    /// `QuantizationCodebook::refit`-triggered re-quantization.
    fn rebuild(&self, items: &[(String, Vec<f32>)]) -> Result<()>;
    /// Opens the write journal before a caller reads the snapshot it will pass to `rebuild`.
    ///
    /// The window a rebuild must protect is "from the snapshot until the new index is installed", not
    /// "while rebuild runs" — a write landing in the caller's own gap is invisible to `rebuild` and would be
    /// thrown away with the old index. Backends that rebuild by swapping provide it; the default is a no-op.
    fn begin_rebuild(&self) {}

    /// Number of live (non-deleted) entries currently in the index.
    fn len(&self) -> usize;

    /// Convenience default: `true` iff [`len`][Self::len] is `0`.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Retrieve the stored raw embedding for `key` as a normalised `f32`
    /// slice, if available.
    ///
    /// Returns `Ok(None)` when:
    /// - the key was never inserted, or
    /// - the concrete backend does not retain raw embeddings after insertion
    ///   (e.g. [`crate::vector::qdrant_backend::QdrantBackend`] manages
    ///   vectors server-side; the `MockEmbedder` test path never writes to
    ///   persistent tables).
    ///
    /// Used exclusively by `consolidate.rs`'s Layer 2 (cosine similarity)
    /// pass to fetch stored embeddings for pairwise comparison without
    /// re-embedding all items.  Only `HnswBackend` provides a meaningful
    /// non-None implementation; all other backends opt out via this default.
    ///
    /// # Feature gate
    ///
    /// The method signature is always compiled; only the `HnswBackend`
    /// implementation reads from the redb `PENDING_VECTORS` / `VECTORS`
    /// tables.  `consolidate.rs` guards the cosine loop with
    /// `#[cfg(feature = "fastembed-onnx")]` so that Layer 2 is only active
    /// when real embeddings are available.
    fn get_embedding(&self, _key: &str) -> crate::error::Result<Option<Vec<f32>>> {
        Ok(None)
    }

    /// Check if the backend should rebuild its internal state, and optionally
    /// perform the rebuild.
    ///
    /// For `HnswBackend`, this triggers a rebuild when soft-deleted
    /// (tombstone) entries exceed 20% of the live set, compacting the index
    /// and clearing the deleted set.
    ///
    /// For other backends (e.g., `QdrantBackend`), this is a no-op.
    ///
    /// Called by `consolidate()` after bulk archive/evict passes to compact
    /// indices that accumulate stale entries.  Returns `true` if a rebuild was
    /// performed, `false` otherwise.
    fn maybe_rebuild(&self) -> Result<bool> {
        Ok(false) // Default: no-op for backends without soft-delete management
    }

    /// Tombstone rebuild from RAW vectors supplied by the caller (F05b, Opus full-codebase review
    /// 2026-12-16): a runtime rebuild must not reconstruct vectors from the quantized side map —
    /// that lowered recall and produced a dump whose hashes did not match the stored vectors, so
    /// the next boot rejected it. The caller opens `begin_rebuild()` before taking the snapshot.
    /// Default: same as `maybe_rebuild` (backends without soft deletes / raw vectors).
    fn maybe_rebuild_from(&self, _raw: &[(String, Vec<f32>)]) -> Result<bool> {
        self.maybe_rebuild()
    }
}
