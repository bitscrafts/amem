//! [`QdrantBackend`]: remote [`crate::vector::VectorBackend`]
//! implementation, compiled only with the `qdrant` Cargo feature (see
//! `agent-memory-core/Cargo.toml`'s `qdrant = ["dep:qdrant-client"]`
//! feature and `PLAN.md`'s "Qdrant-ready vector backend" section).
//!
//! Unlike [`crate::vector::hnsw_backend::HnswBackend`], this backend does
//! **not** use [`crate::quantize::QuantizationCodebook`] — Qdrant performs
//! its own (typically more sophisticated) quantization server-side, so
//! `store::schema::VECTORS`/`PENDING_VECTORS` are simply unused while this
//! backend is active (see `PLAN.md`'s redb schema notes).

use crate::error::{Error, Result};
use crate::vector::backend::VectorBackend;

// TODO(verify): confirm qdrant-client 1.x API surface. As of the 1.x
// series the crate renamed its client type from `QdrantClient` to `Qdrant`
// (builder via `Qdrant::from_url(url).api_key(key).build()`), and moved
// collection/point operations onto that type directly rather than a
// separate `QdrantClientConfig`. Verify the exact type/method names
// against the pinned `qdrant-client = "1"` version before implementing
// bodies below; adjust the `client` field type and constructor
// accordingly if the API differs.
use qdrant_client::Qdrant;

/// Remote Qdrant-backed [`VectorBackend`] implementation.
///
/// Constructed once by [`crate::memory::AgentMemory::new`] when
/// `MemoryConfig::vector_backend` is `VectorBackendKind::Qdrant { .. }`,
/// then referenced everywhere else in the crate only via the
/// [`VectorBackend`] trait object — see the hard rule documented on
/// [`crate::vector::backend::VectorBackend`].
pub struct QdrantBackend {
    /// Connected Qdrant client handle.
    client: Qdrant,
    /// Name of the Qdrant collection this backend reads/writes.
    collection: String,
}

impl QdrantBackend {
    /// Connect to the Qdrant instance at `url` (optionally authenticating
    /// with `api_key`), and ensure `collection` exists with vector
    /// dimension `dim` and an appropriate distance metric (cosine, to
    /// match [`crate::vector::hnsw_backend::HnswBackend`]'s metric choice
    /// for consistent behavior across backends) — creating the collection
    /// if it does not already exist.
    pub async fn connect(
        url: &str,
        collection: &str,
        api_key: Option<&str>,
        dim: usize,
    ) -> Result<Self> {
        let _ = (url, collection, api_key, dim);
        todo!(
            "build a Qdrant client from `url`/`api_key` (see TODO(verify) above for \
             exact builder API), call the collection-exists check, and if absent \
             create it with vector size `dim` and Cosine distance; return \
             Self {{ client, collection: collection.to_string() }}"
        )
    }
}

impl VectorBackend for QdrantBackend {
    fn insert(&self, key: &str, embedding: &[f32]) -> Result<()> {
        let _ = (key, embedding);
        todo!(
            "upsert a point into self.collection with id derived from `key` (Qdrant \
             point ids are u64/uuid, not arbitrary strings — likely need a key<->id \
             mapping persisted in store::schema::META, or use a deterministic UUIDv5 \
             of `key` as the point id) and payload {{ \"key\": key }} for reverse \
             lookup; this trait method is sync but the qdrant-client call is async — \
             bridge via a blocking call on a tokio runtime handle, documented choice \
             TBD at implementation time"
        )
    }

    fn remove(&self, key: &str) -> Result<()> {
        let _ = key;
        todo!("delete the point corresponding to `key` from self.collection")
    }

    fn search(&self, query: &[f32], k: usize) -> Result<Vec<(String, f32)>> {
        let _ = (query, k);
        todo!(
            "run a Qdrant search request against self.collection for the top `k` \
             points nearest `query`, mapping each result's payload \"key\" field back \
             to (key, score) pairs"
        )
    }

    fn rebuild(&self, items: &[(String, Vec<f32>)]) -> Result<()> {
        let _ = items;
        todo!(
            "for a remote backend this likely means: delete and recreate the \
             collection, then batch-upsert every (key, embedding) in `items`; \
             consider whether this should instead be a no-op / unsupported for \
             Qdrant (Qdrant does not need periodic compaction the way soft-deleted \
             HNSW graphs do) — decide during implementation and update this doc \
             comment"
        )
    }

    fn len(&self) -> usize {
        // NOTE: `len` is synchronous in the `VectorBackend` trait but a
        // Qdrant collection count is an async network call. Returning a
        // cached/approximate count (refreshed on insert/remove) is one
        // option; blocking on the async call is another. Decide during
        // implementation.
        let _ = &self.client;
        let _ = &self.collection;
        todo!("return (possibly cached) point count for self.collection")
    }
}

/// Placeholder conversion for Qdrant client errors into [`Error::Vector`],
/// referenced from the `todo!()` bodies above once implemented.
#[allow(dead_code)]
fn map_qdrant_error<E: std::fmt::Display>(err: E) -> Error {
    Error::Vector(err.to_string())
}
