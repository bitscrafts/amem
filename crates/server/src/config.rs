//! CLI/environment configuration for the `amem` binary, parsed via
//! `clap::Parser`.
//!
//! Every field can also be set via the corresponding environment variable
//! (`clap`'s `env` feature, already enabled on the workspace `clap`
//! dependency) — variable names match `PLAN.md`'s "REST API" section
//! exactly. This is pure `clap`-derive plumbing with no algorithmic
//! content, so — unlike the rest of this crate — it is a real (non-`todo!()`)
//! implementation.

use std::path::PathBuf;

use clap::Parser;

/// Runtime configuration for the `amem` binary.
///
/// Constructed in `main.rs` via [`ServerConfig::parse`] (or
/// [`ServerConfig::parse_from`] in tests that need to override
/// environment/argv).
#[derive(Debug, Clone, Parser)]
#[command(
    name = "amem",
    // clap's own `--version` is never reached: `main.rs` answers `--version`
    // before clap runs, printing the identity object as one JSON line (the
    // same object `/v1/health` embeds). `BUILD_ID` is kept here so `--help`
    // shows a meaningful version string too.
    version = crate::identity::BUILD_ID,
    about = "amem — agent memory: one process serving REST (/v1/*) and MCP (/mcp) over one store.",
    long_about = "amem — agent memory.\n\n\
        ONE process serving BOTH the REST routes (/v1/*) and the MCP tool surface\n\
        (/mcp) over ONE store. There is no second listener and no way to point the\n\
        MCP surface at a different store.\n\n\
        Configuration is taken from flags or the matching AGENT_MEMORY_* environment\n\
        variables (the variables are what the systemd unit sets).\n\n\
        NOTE ON --data-dir: the default is RELATIVE (\"./data\"), so running this\n\
        binary by hand from an arbitrary directory silently creates and serves an\n\
        EMPTY store there. That looks healthy. Always pass an absolute --data-dir\n\
        (or AGENT_MEMORY_DATA_DIR) when running by hand; GET /v1/health reports the\n\
        store actually in use under `store.data_dir`."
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
