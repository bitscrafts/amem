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

#![allow(dead_code)]
include!("memory_parts/part01.rs");
include!("memory_parts/part02.rs");
include!("memory_parts/part03.rs");
include!("memory_parts/part04.rs");
include!("memory_parts/part05.rs");
include!("memory_parts/part06.rs");
include!("memory_parts/part07.rs");
include!("memory_parts/part08.rs");
include!("memory_parts/part10.rs");
include!("memory_parts/part09.rs");
