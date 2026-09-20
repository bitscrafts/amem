//! Runtime configuration for [`crate::AgentMemory`].
//!
//! `MemoryConfig` is the single input `AgentMemory::new` needs to construct
//! every subsystem (redb `data_dir`, embedding dimension for HNSW/Qdrant
//! collection sizing, quantizer calibration sample size, and which
//! [`crate::vector::VectorBackend`] implementation to build). See
//! `PLAN.md`'s "Qdrant-ready vector backend" section for the design
//! rationale behind `VectorBackendKind`.

use std::path::PathBuf;

/// Selects which [`crate::vector::VectorBackend`] implementation
/// [`crate::memory::AgentMemory::new`] constructs.
///
/// This is the **only** place in the crate that is allowed to distinguish
/// backend kinds by value before construction; once `AgentMemory::new` has
/// matched on this enum and built a `Box<dyn VectorBackend>`, every other
/// module (`search.rs`, `consolidate.rs`, REST/MCP handlers) only ever sees
/// the trait object.
#[derive(Debug, Clone, PartialEq)]
pub enum VectorBackendKind {
    /// Embedded `hnsw_rs` index with hand-rolled int8 scalar quantization
    /// (see `quantize.rs`). Zero external infra, always compiled, default
    /// backend.
    Hnsw,

    /// Remote Qdrant collection. Only constructible when this crate is
    /// compiled with the `qdrant` feature (see `vector/qdrant_backend.rs`).
    /// Qdrant performs its own quantization, so `QuantizationCodebook` is
    /// unused on this path.
    #[cfg(feature = "qdrant")]
    Qdrant {
        /// Base URL of the Qdrant instance, e.g. `http://localhost:6334`.
        url: String,
        /// Name of the Qdrant collection to use (created if missing, see
        /// `QdrantBackend::connect`).
        collection: String,
        /// Optional API key for authenticated Qdrant deployments.
        api_key: Option<String>,
    },
}

/// Top-level configuration passed to [`crate::memory::AgentMemory::new`].
///
/// Every field here maps directly onto a subsystem described in
/// `PLAN.md`'s architecture table:
/// - `data_dir` → base directory for the `redb` database file, the
///   `tantivy` index directory, and the persisted `ConceptGraph` JSON
///   snapshot.
/// - `embedding_dim` → dimensionality of vectors produced by the active
///   [`crate::embedder::Embedder`]; used to size the HNSW index and/or
///   validate/create the Qdrant collection.
/// - `calibration_sample_size` → number of raw embeddings buffered in the
///   `PENDING_VECTORS` redb table before [`crate::quantize::QuantizationCodebook::fit`]
///   is first run (`HnswBackend` only).
/// - `vector_backend` → see [`VectorBackendKind`].
#[derive(Debug, Clone)]
pub struct MemoryConfig {
    /// Base directory for all persisted state (redb file, tantivy index,
    /// concept graph snapshot). Created if it does not exist.
    pub data_dir: PathBuf,

    /// Dimensionality of embeddings produced by the configured
    /// [`crate::embedder::Embedder`]. Must match the embedder's
    /// `Embedder::dimension()` at `AgentMemory::new` time.
    pub embedding_dim: usize,

    /// Number of raw (pre-quantization) embeddings to buffer in
    /// `PENDING_VECTORS` before fitting the initial
    /// [`crate::quantize::QuantizationCodebook`]. Ignored when
    /// `vector_backend` is `VectorBackendKind::Qdrant`.
    pub calibration_sample_size: usize,

    /// Which [`VectorBackend`][crate::vector::VectorBackend] implementation
    /// to construct. See [`VectorBackendKind`].
    pub vector_backend: VectorBackendKind,
}

impl Default for MemoryConfig {
    /// Sensible local-development defaults: `./data` directory, a 384-dim
    /// embedding space (matches common small sentence-transformer models
    /// used by `fastembed`'s default model), a 256-sample calibration
    /// window (per `PLAN.md`'s "first 256 embeddings buffered raw"), and
    /// the embedded `HnswBackend`.
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("./data"),
            embedding_dim: 384,
            calibration_sample_size: 256,
            vector_backend: VectorBackendKind::Hnsw,
        }
    }
}
