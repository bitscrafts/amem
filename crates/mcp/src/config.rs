//! CLI/environment configuration for the former standalone
//! `agent-memory-mcp` binary, parsed via `clap::Parser`. Retained as
//! library API after spec-01 Phase 2 removed that binary (the single
//! `amem` binary now mounts this crate's router at `/mcp`); nothing in
//! the merged server constructs it.
//!
//! Every field can also be set via the corresponding environment variable
//! (`clap`'s `env` feature, already enabled on the workspace `clap`
//! dependency) — variable names match `PLAN.md`'s "MCP server" section
//! exactly. This is pure `clap`-derive plumbing with no algorithmic
//! content, so — unlike the rest of this crate — it is a real (non-`todo!()`)
//! implementation.

use std::path::PathBuf;

use clap::Parser;

/// Runtime configuration for the former standalone `agent-memory-mcp`
/// binary (now library-only; kept so existing consumers and tests keep
/// compiling — see the module doc).
///
/// Built via [`McpConfig::parse`] (or [`McpConfig::parse_from`] in tests
/// that need to override environment/argv).
#[derive(Debug, Clone, Parser)]
#[command(
    name = "agent-memory-mcp",
    about = "MCP server (rmcp, Streamable HTTP transport) for agent-memory-core. Exposes \
             store_insight/search_memory/retrieve_by_tag/consolidate_memory/health_check \
             as MCP tools on port 7421 (default)."
)]
pub struct McpConfig {
    /// Address the MCP Streamable HTTP listener binds to. Reachable from
    /// both the Mac and host per `PLAN.md`'s deployment topology.
    #[arg(long, env = "AGENT_MEMORY_MCP_BIND_ADDR", default_value = "0.0.0.0")]
    pub bind_addr: String,

    /// Port the MCP Streamable HTTP listener binds to.
    ///
    /// Per `PLAN.md`'s "MCP server" section (distinct from port 7420 used
    /// by `agent-memory-server`'s REST API so both can run side-by-side).
    #[arg(long, env = "AGENT_MEMORY_MCP_BIND_PORT", default_value = "7421")]
    pub bind_port: u16,

    /// Optional bearer token. When `Some`, every MCP tool invocation except
    /// `health_check` should verify a matching `Authorization: Bearer <token>`
    /// header before forwarding to `AgentMemory`. When `None`, authentication
    /// is disabled entirely. Shares the same env var as `agent-memory-server`
    /// so a single secret covers both services.
    #[arg(long, env = "AGENT_MEMORY_BEARER_TOKEN")]
    pub bearer_token: Option<String>,

    /// Base directory for `agent-memory-core`'s persisted state (redb
    /// database, tantivy index, concept graph snapshot) — forwarded into
    /// `agent_memory_core::config::MemoryConfig::data_dir` when
    /// constructing `AgentMemory` in `main.rs`. Shares the same env var as
    /// `agent-memory-server` so both processes can open the same `redb` database
    /// (the store supports concurrent readers, single writer — see
    /// `ARCHITECTURE.md` §1).
    #[arg(long, env = "AGENT_MEMORY_DATA_DIR", default_value = "./data")]
    pub data_dir: PathBuf,
}
