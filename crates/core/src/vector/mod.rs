//! Vector search subsystem: the backend-agnostic [`VectorBackend`] trait
//! plus two implementations — the always-compiled embedded
//! [`hnsw_backend::HnswBackend`] and the feature-gated
//! [`qdrant_backend::QdrantBackend`]. See `PLAN.md`'s "Qdrant-ready vector
//! backend" section for the design rationale.

pub mod backend;
pub mod hnsw_backend;
#[cfg(feature = "qdrant")]
pub mod qdrant_backend;

pub use backend::VectorBackend;
