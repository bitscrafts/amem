//! CLI/environment configuration for the `agent-memory-server` binary,
//! parsed via `clap::Parser`.
//!
//! Every field can also be set via the corresponding environment variable
//! (`clap`'s `env` feature, already enabled on the workspace `clap`
//! dependency) — variable names match `PLAN.md`'s "REST API" section
//! exactly. This is pure `clap`-derive plumbing with no algorithmic
//! content, so — unlike the rest of this crate — it is a real (non-`todo!()`)
//! implementation.

use std::path::PathBuf;

use clap::Parser;

/// Runtime configuration for the `agent-memory-server` binary.
///
/// Constructed in `main.rs` via [`ServerConfig::parse`] (or
/// [`ServerConfig::parse_from`] in tests that need to override
/// environment/argv).
#[derive(Debug, Clone, Parser)]
#[command(
    name = "agent-memory-server",
    about = "REST API (axum) for agent-memory-core, bound 0.0.0.0, optional bearer-token auth."
)]
pub struct ServerConfig {
    /// Address the HTTP listener binds to. Reachable from both the Mac
    /// and lnx per `PLAN.md`'s deployment topology.
    #[arg(long, env = "AGENT_MEMORY_BIND_ADDR", default_value = "0.0.0.0")]
    pub bind_addr: String,

    /// Port the HTTP listener binds to.
    #[arg(long, env = "AGENT_MEMORY_BIND_PORT", default_value = "7420")]
    pub bind_port: u16,

    /// Optional bearer token. When `Some`, every route except
    /// `GET /v1/health` requires a matching
    /// `Authorization: Bearer <token>` header (see `auth::bearer_auth`).
    /// When `None`, authentication is disabled entirely.
    #[arg(long, env = "AGENT_MEMORY_BEARER_TOKEN")]
    pub bearer_token: Option<String>,

    /// Base directory for `agent-memory-core`'s persisted state (redb
    /// database, tantivy index, concept graph snapshot) — forwarded into
    /// `agent_memory_core::config::MemoryConfig::data_dir` when
    /// constructing `AgentMemory` in `main.rs`.
    #[arg(long, env = "AGENT_MEMORY_DATA_DIR", default_value = "./data")]
    pub data_dir: PathBuf,
}
