//! MCP tool definitions for `agent-memory-mcp`.
//!
//! Defines [`AgentMemoryTools`] — the `rmcp` [`ServerHandler`] that exposes
//! seven tools from `agent-memory-core::AgentMemory` to MCP clients:
//!
//! | Tool name | Description |
//! |---|---|
//! | `store_insight` | Persist a new memory item (key, content, tags, scope, importance, insight_type) |
//! | `search_memory` | Hybrid RRF semantic+BM25 search scoped to a topic, optionally filtered by type |
//! | `retrieve_by_tag` | List memory items matching a tag |
//! | `catalog_memory` | Retrieve compact catalog (key, title, type, tags, importance) for a topic |
//! | `upsert_insight` | Insert or enrich a memory item; if key exists, merge content/tags |
//! | `consolidate_memory` | Trigger a decay/merge/eviction consolidation pass |
//! | `health_check` | Liveness probe — always responds `ok` regardless of subsystem state |
//!
//! The `rmcp` macros (`#[tool_router]`, `#[tool]`, `#[tool_handler]`) are
//! used for clean, declarative tool registration (same pattern shown in
//! `rmcp`'s own integration tests in the registry source). Tool bodies are
//! `todo!()` because the `agent-memory-core` subsystems they delegate to are
//! themselves skeleton-only; shapes and doc comments describe the intended
//! implementation per `PLAN.md`'s "MCP tools" section.
//!
//! **Auth**: `AgentMemoryTools` holds `bearer_token: Option<String>`. Per
//! `PLAN.md`, the MCP transport layer (axum + rmcp) does not do bearer-token
//! auth natively; each non-trivial tool should extract the
//! `Authorization: Bearer` header from the HTTP request parts injected by
//! `StreamableHttpService` into `rmcp`'s extension map, compare against
//! `self.bearer_token`, and return an error result if they don't match. The
//! `health_check` tool skips auth unconditionally.

#![allow(dead_code)]
include!("tools_parts/part01.rs");
include!("tools_parts/part02.rs");
include!("tools_parts/part03.rs");
include!("tools_parts/part04.rs");
include!("tools_parts/part06.rs");
include!("tools_parts/part05.rs");
