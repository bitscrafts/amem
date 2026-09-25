//! [`Embedder`]: the trait abstracting text -> vector embedding, plus two
//! implementations — [`MockEmbedder`] (deterministic, always compiled,
//! used by every test in this crate per `PLAN.md`'s "Testing Strategy")
//! and [`FastEmbedEmbedder`] (real local ONNX embeddings, feature-gated).

use crate::error::Result;

/// Produces a fixed-dimensionality embedding vector for a piece of text.
///
/// Implementations must be deterministic for a given `(text, model)` pair
/// — [`crate::memory::AgentMemory`] does not cache embeddings across calls
/// beyond what [`crate::vector::VectorBackend`] itself stores.
#[async_trait::async_trait]
pub trait Embedder: Send + Sync {
    /// Embed `text`, returning a vector of length
    /// [`dimension`][Self::dimension].
    async fn embed(&self, text: &str) -> Result<Vec<f32>>;

    /// Embed a batch of texts, returning one vector (of length
    /// [`dimension`][Self::dimension]) per input, in input order.
    ///
    /// **Contract**: `embed_batch(texts)[i]` must equal
    /// `embed(&texts[i])` — batching is a pure performance optimization,
    /// never a semantic change.
    ///
    /// The default implementation loops over [`embed`][Self::embed];
    /// implementations backed by models with a native batch API (e.g.
    /// `FastEmbedEmbedder` — one ONNX session call for the whole slice)
    /// should override it to amortize per-call overhead. Used by
    /// `AgentMemory::consolidate`'s quantizer-recalibration re-embedding
    /// loop.
    async fn embed_batch(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let mut out = Vec::with_capacity(texts.len());
        for text in texts {
            out.push(self.embed(text).await?);
        }
        Ok(out)
    }

    /// Dimensionality of vectors produced by [`embed`][Self::embed]. Must
    /// match `MemoryConfig::embedding_dim` — checked by
    /// `AgentMemory::new`.
    fn dimension(&self) -> usize;
}

/// Deterministic, dependency-free embedder used in every test in this
/// crate (per `PLAN.md`'s "Testing Strategy": "`MockEmbedder`
/// (deterministic) used in all tests to avoid downloading ONNX models in
/// CI").
///
/// # Scheme
///
/// For a given `(text, dimension_index)` pair, hashes the text together
/// with the dimension index (via [`std::hash::Hash`] /
/// [`std::collections::hash_map::DefaultHasher`]) and maps the resulting
/// `u64` into `[-1.0, 1.0]`. This is **not** a semantically meaningful
/// embedding (unrelated strings do not cluster) — it exists purely so
/// storage/retrieval plumbing (quantization round-trips, HNSW insert/
/// search, RRF fusion) can be exercised without a real embedding model.
/// Identical input text always produces the identical vector, which is
/// sufficient for round-trip and "does this exact item come back" style
/// integration tests.
pub struct MockEmbedder {
    dim: usize,
}

impl MockEmbedder {
    /// Construct a mock embedder that produces `dim`-dimensional vectors.
    pub fn new(dim: usize) -> Self {
        Self { dim }
    }
}

#[async_trait::async_trait]
impl Embedder for MockEmbedder {
    async fn embed(&self, text: &str) -> Result<Vec<f32>> {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        let mut vector = Vec::with_capacity(self.dim);
        for dim_index in 0..self.dim {
            let mut hasher = DefaultHasher::new();
            text.hash(&mut hasher);
            dim_index.hash(&mut hasher);
            let hashed = hasher.finish();
            // Map [0, u64::MAX] -> [-1.0, 1.0].
            let normalized = (hashed as f64 / u64::MAX as f64) * 2.0 - 1.0;
            vector.push(normalized as f32);
        }
        Ok(vector)
    }

    /// Explicit batch override: identical results to per-item `embed`
    /// (hashing is cheap; this exists so the batch path is exercised in
    /// tests exactly as it will be for real embedders).
    async fn embed_batch(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let mut out = Vec::with_capacity(texts.len());
        for text in texts {
            out.push(self.embed(text).await?);
        }
        Ok(out)
    }

    fn dimension(&self) -> usize {
        self.dim
    }
}

/// Real local ONNX embedder backed by
/// [`fastembed`](https://docs.rs/fastembed), only compiled with the
/// `fastembed-onnx` feature (see `crates/core/Cargo.toml`). Per
/// `PLAN.md`'s "Embeddings" row: fully local, no network call at
/// inference time, no API key — model weights are downloaded once and
/// cached on disk by the `fastembed` crate itself.
#[cfg(feature = "fastembed-onnx")]
pub struct FastEmbedEmbedder {
    /// The underlying `fastembed` text embedding model handle.
    model: fastembed::TextEmbedding,
    /// Dimensionality of the loaded model's output (must match
    /// `MemoryConfig::embedding_dim`).
    dim: usize,
}

#[cfg(feature = "fastembed-onnx")]
// The `Error` enum is large due to redb/tantivy variants; these constructors
// can't box it without changing the public API across the whole crate.
impl FastEmbedEmbedder {
    /// Load (downloading/caching on first use) the given `fastembed` model.
    ///
    /// This is a **blocking** call (ONNX session init + optional model download).
    /// Call it inside `tokio::task::block_in_place` when constructing from an
    /// async context.
    pub fn new(model: fastembed::EmbeddingModel, dim: usize) -> Result<Self> {
        let te = fastembed::TextEmbedding::try_new(fastembed::InitOptions::new(model))
            .map_err(|e| crate::error::Error::Embedding(e.to_string()))?;
        Ok(Self { model: te, dim })
    }

    /// Convenience constructor: load `AllMiniLML6V2` (384-dim), the default
    /// model used by both `agent-memory-server` and `agent-memory-mcp`.
    ///
    /// Callers do not need a direct dependency on the `fastembed` crate.
    pub fn default_model() -> Result<Self> {
        Self::new(fastembed::EmbeddingModel::AllMiniLML6V2, 384)
    }
}

#[cfg(feature = "fastembed-onnx")]
#[async_trait::async_trait]
impl Embedder for FastEmbedEmbedder {
    async fn embed(&self, text: &str) -> Result<Vec<f32>> {
        let text = text.to_owned();
        // fastembed's embed is synchronous (ONNX runtime, no network call at
        // inference time).  Bridge into this async method via block_in_place so
        // the Tokio scheduler can steal work from other threads while this one
        // blocks.  Requires a multi-threaded runtime (both binary entry points
        // use #[tokio::main] which defaults to multi-thread).
        let embeddings = tokio::task::block_in_place(|| self.model.embed(vec![text], None))
            .map_err(|e| crate::error::Error::Embedding(e.to_string()))?;

        embeddings.into_iter().next().ok_or_else(|| {
            crate::error::Error::Embedding("fastembed returned zero embedding vectors".into())
        })
    }

    /// Native batch embedding: one ONNX session call for the whole slice
    /// (fastembed accepts `Vec<impl AsRef<str>>` natively), instead of the
    /// default per-item loop — amortizes tokenization/session overhead in
    /// `consolidate`'s re-embedding pass.
    async fn embed_batch(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let owned: Vec<String> = texts.to_vec();
        let embeddings = tokio::task::block_in_place(|| self.model.embed(owned, None))
            .map_err(|e| crate::error::Error::Embedding(e.to_string()))?;
        if embeddings.len() != texts.len() {
            return Err(crate::error::Error::Embedding(format!(
                "fastembed returned {} vectors for {} inputs",
                embeddings.len(),
                texts.len()
            )));
        }
        Ok(embeddings)
    }

    fn dimension(&self) -> usize {
        self.dim
    }
}

/// Exactly one test exercises the real `FastEmbedEmbedder` (per PLAN.md's
/// Testing Strategy).  It is `#[ignore]` by default because it downloads and
/// caches the ONNX model weights on first run (~23 MB for AllMiniLML6V2).
/// Run explicitly with:
///   `cargo test -p agent-memory-core --features fastembed-onnx -- --ignored`
#[cfg(all(test, feature = "fastembed-onnx"))]
mod fastembed_tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "downloads ONNX model weights on first run; run with --ignored"]
    async fn test_fastembed_embedder_produces_384_dim_vector() {
        let embedder = tokio::task::block_in_place(FastEmbedEmbedder::default_model)
            .expect("FastEmbedEmbedder::default_model failed");

        assert_eq!(embedder.dimension(), 384);

        let vec = embedder.embed("hello world").await.expect("embed failed");
        assert_eq!(vec.len(), 384, "AllMiniLML6V2 must produce 384-dim vectors");

        // Determinism: same text -> same vector.
        let vec2 = embedder.embed("hello world").await.expect("embed failed");
        assert_eq!(
            vec, vec2,
            "embedding must be deterministic for identical input"
        );

        // Different text -> different vector (basic sanity check).
        let vec3 = embedder
            .embed("completely unrelated content")
            .await
            .unwrap();
        assert_ne!(
            vec, vec3,
            "different inputs should produce different embeddings"
        );
    }
}
