//! [`HnswBackend`]: the always-compiled, embedded default
//! [`crate::vector::VectorBackend`] implementation.
//!
//! Uses [`hnsw_rs`](https://docs.rs/hnsw_rs) directly for the approximate
//! nearest-neighbour graph, and [`crate::quantize::QuantizationCodebook`]
//! for int8 scalar quantization of stored vectors (see `quantize.rs`'s
//! module doc comment for the algorithm).
//!
//! ## Prior art
//!
//! The incremental-insert-with-soft-delete design (avoiding a full
//! `O(n log n × d)` rebuild on every insert) is inspired by a read-only
//! reference copy of a prior `hnsw_rs`-based vector index implementation,
//! kept at
//! `../../docs/agent-memory/prior-art/demo-repo-vector_index.rs.reference`
//! (relative to this crate's root, `crates/core/`). Per this
//! workspace's hard constraint (see `CLAUDE.md`), that reference copy is
//! never compiled or imported — `HnswBackend` below is an **independent
//! reimplementation** that additionally integrates
//! `crate::quantize::QuantizationCodebook`, which the reference design does
//! not have (it stores raw `f32` vectors; this backend stores quantized
//! `i8` vectors dequantized on read/insert).
//!
//! ## Lifetime note
//!
//! `hnsw_rs::Hnsw<'b, T, D>` is generic over a lifetime for borrowed-slice
//! data. When inserting via `insert((&[T], usize))`, `hnsw_rs` copies the
//! slice internally into a `Vec<T>` (the `PointData::V` variant), so the
//! graph can be typed as `Hnsw<'static, f32, DistCosine>` without requiring
//! any data to outlive the graph itself. This avoids `Box::leak` usage —
//! the `'static` bound is satisfied by always inserting owned-copy data.
//!
//! ## Calibration dance
//!
//! The first `calibration_sample_size` embeddings are buffered in a
//! `pending` Vec (raw `f32`). Once the buffer fills, [`QuantizationCodebook::fit`]
//! is called, the pending embeddings are flushed into the HNSW graph, and
//! all subsequent inserts go directly into the graph. This ensures the
//! codebook is fit from a representative initial distribution before the
//! HNSW graph is populated.

include!("hnsw_backend_parts/rebuild.rs");
include!("hnsw_backend_parts/part01.rs");
include!("hnsw_backend_parts/part02.rs");
include!("hnsw_backend_parts/part03.rs");
