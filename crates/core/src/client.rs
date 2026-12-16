//! [`AgentMemoryClient`]: `reqwest`-based REST client for
//! `agent-memory-server`, only compiled with the `client` feature (see
//! `crates/core/Cargo.toml`'s `client = ["dep:reqwest"]`).
//!
//! Lets other in-workspace Rust code (per the workspace `CLAUDE.md`'s
//! cross-research knowledge-sharing principle) consume a running
//! `agent-memory-server` instance remotely instead of linking
//! `agent-memory-core` directly and running an embedded
//! [`crate::memory::AgentMemory`]. Mirrors the REST API surface documented
//! in `PLAN.md`'s "REST API" section exactly.
//!
//! [`AgentMemoryClient`] also implements [`crate::memory::MemoryService`] so
//! that `agent-memory-mcp` can proxy all tool invocations through the REST API
//! when `AGENT_MEMORY_REST_URL` is set, making both services share one redb
//! database (the REST service's) and ensuring every MCP write is immediately
//! visible to REST searches and nightly consolidation.

include!("client_parts/part01.rs");
include!("client_parts/part02.rs");
