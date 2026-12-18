//! # agent-memory-core
//!
//! Compact, self-contained, pure-Rust persistent memory library for
//! agentic LLM systems in this workspace. This crate is the entire
//! algorithmic surface of the `agent-memory` service — no network/HTTP
//! concerns live here (those are `agent-memory-server`'s REST layer and
//! `agent-memory-mcp`'s MCP layer, both thin binaries depending only on
//! this crate).
//!
//! **Status**: skeleton only. See `../../PLAN.md` (this crate's workspace
//! root) for the full architecture, staged implementation order, and
//! verification checklist; every `todo!()` body in this crate corresponds
//! to a documented step there.
//!
//! ## Architecture
//!
//! [`AgentMemory`] is the public facade, composed from these subsystems:
//!
//! - **Storage** ([`store`]) — [`store::RedbStore`], an ACID `redb`
//!   database. Primary source of truth: item records (`ITEMS`) plus
//!   topic/tag/global/shared index tables, all maintained atomically per
//!   write (see `store::schema`'s table docs).
//! - **Vector search** ([`vector`]) — the [`vector::VectorBackend`] trait
//!   is the seam between an embedded default
//!   ([`vector::hnsw_backend::HnswBackend`], `hnsw_rs` + hand-rolled int8
//!   quantization via [`quantize`]) and an optional remote backend
//!   ([`vector::qdrant_backend::QdrantBackend`], behind the `qdrant`
//!   feature). No other module may depend on which concrete backend is
//!   active.
//! - **Full-text search** ([`fulltext`]) — [`fulltext::FulltextIndex`],
//!   real BM25 scoring via `tantivy`.
//! - **Graph expansion** ([`graph`]) — [`graph::ConceptGraph`], a
//!   `petgraph`-backed keyword co-occurrence graph for GraphRAG-style
//!   query expansion (cross-topic relationship surfacing).
//! - **Embeddings** ([`embedder`]) — the [`embedder::Embedder`] trait,
//!   implemented by a fully local ONNX model
//!   ([`embedder::FastEmbedEmbedder`], behind the `fastembed-onnx`
//!   feature) and a deterministic hash-based
//!   [`embedder::MockEmbedder`] used throughout this crate's test suite.
//! - **Retrieval fusion** ([`search`]) — Reciprocal Rank Fusion across
//!   BM25 + vector + graph-expanded-vector rankings, plus a temporal decay
//!   multiplier.
//! - **Data lifecycle** ([`consolidate`], [`conflict`]) —
//!   [`consolidate::consolidate`]: importance decay, near-duplicate
//!   merging, conflict detection, and archive-before-hard-delete eviction.
//! - **REST client** ([`client`], behind the `client` feature) — an
//!   optional `reqwest`-based [`client::AgentMemoryClient`] for other
//!   in-workspace Rust code to consume a remote `agent-memory-server`
//!   instance without linking this crate's storage/vector/fulltext
//!   internals directly.
//!
//! ## Hard constraint
//!
//! `crates/demo-repo/` (a separate, standalone Cargo workspace elsewhere in
//! this repository) is never imported, depended upon, or referenced by
//! path anywhere in this crate. Prior-art inspiration for [`vector`] and
//! [`graph`] is cited via local read-only reference copies — see the doc
//! comments on [`vector::hnsw_backend`] and [`graph`] for the exact paths.
//! See this crate's `../CLAUDE.md` for the full statement of this
//! constraint.

pub mod code_impact;
#[cfg(feature = "code-index")]
pub mod code_index;
pub mod condense;
pub mod config;
pub mod conflict;
pub mod consolidate;
pub mod embedder;
pub mod entity_graph;
#[cfg(feature = "entity-graph")]
pub mod entity_graph_io;
#[cfg(feature = "entity-graph")]
pub mod entity_graph_nav;
#[cfg(feature = "entity-graph")]
pub mod entity_reader;
#[cfg(feature = "entity-graph")]
pub mod entity_snapshot;
pub mod error;
pub mod eval;
pub mod fulltext;
#[cfg(feature = "entity-graph")]
pub mod grade_gate;
pub mod graph;
pub mod graph_lane;
pub mod graph_lane_paired;
#[cfg(feature = "entity-graph")]
pub mod graph_retrieval;
/// NEED-003 (minimal): maintenance lease, idle gate and the entity-extraction drain.
#[cfg(all(feature = "entity-graph", feature = "llm"))]
pub mod maintenance;
pub mod memory;
pub mod quantize;
pub mod search;
pub mod store;
pub mod synthesis;
pub mod telemetry;
pub mod tracking;
pub mod types;
pub mod vector;

#[cfg(feature = "client")]
pub mod client;

#[cfg(feature = "llm")]
pub mod llm;

pub use config::{MemoryConfig, VectorBackendKind};
pub use consolidate::{ConsolidateOptions, ConsolidationReport};
pub use error::{Error, Result};
pub use memory::{AgentMemory, IndexPhase, MemoryService, PendingIndexRebuild, StoreStats};
pub use types::{
    ConflictResolutionPlan, MemoryItem, MemoryScope, Metadata, ResolutionOption, UsageKind,
    UsageRecord,
};

#[cfg(feature = "client")]
pub use client::AgentMemoryClient;
