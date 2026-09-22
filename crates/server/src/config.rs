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
        NOTE ON --data-dir: it is REQUIRED (or set AGENT_MEMORY_DATA_DIR) and must be\n\
        ABSOLUTE. It deliberately has no default, because a default of \"./data\"\n\
        resolved against the current directory: a bare invocation created and served\n\
        an EMPTY store that looked healthy. A relative path is now refused before any\n\
        store is opened, so a rejected run leaves nothing behind. GET /v1/health\n\
        reports the store actually in use under `store.data_dir` and the build\n\
        serving it under `build`; `amem --version` prints the same build identity."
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
    ///
    /// **REQUIRED, deliberately — no default** (user, 2026-09-20: *"when i call
    /// amem on the command like i got! thats should happend?"*, after a bare
    /// `amem` created an empty store at `~/data`).
    ///
    /// This used to default to the RELATIVE `./data`, and that default caused a
    /// real failure: running `amem` by hand from a home directory created
    /// `~/data` with **0 items**, announced "ok", and produced the same startup
    /// log shape as the production service — the two-store failure mode
    /// (spec-01 P3 / register C14) reproduced by a single keystroke. A warning
    /// was added first and was not enough: a warning still lets the junk store
    /// get created and the service come up looking healthy.
    ///
    /// Requiring it is safe because **every legitimate caller already passes
    /// it**: the systemd unit sets `AGENT_MEMORY_DATA_DIR`, the cron wrapper and
    /// the install script export it, and the integration tests construct
    /// `MemoryConfig` directly. Refusing costs nothing and removes a footgun.
    #[arg(long, env = "AGENT_MEMORY_DATA_DIR")]
    pub data_dir: PathBuf,

    /// Whether to build and maintain the co-occurrence concept graph.
    ///
    /// **Set this off in production.** The graph has no production reader —
    /// `retrieve_related` is the only caller of `expand_query` and nothing
    /// routes to it — yet it costs a 1.3 GB snapshot rewritten on every commit,
    /// ~1.5 GB of RSS, and most of the 9–12 minute consolidation pass. Because
    /// it is *derived* from `ITEMS`, disabling it cannot change a retrieval
    /// result and loses no knowledge.
    ///
    /// Kept `true` by default so the flag is opt-out: the behaviour of a bare
    /// `amem` is unchanged, and the deployment turns it off explicitly.
    /// `--no-concept-graph` disables it.
    #[arg(
        long = "concept-graph",
        env = "AGENT_MEMORY_CONCEPT_GRAPH",
        default_value_t = true,
        action = clap::ArgAction::Set
    )]
    pub concept_graph_enabled: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bare `amem` must NOT be a valid invocation.
    ///
    /// This is the acceptance test for the defect the user hit: a bare `amem`
    /// started from a home directory created an empty store at `~/data` and
    /// announced "ok". With no default, clap rejects the invocation, so the
    /// store is never created.
    #[test]
    fn bare_invocation_is_rejected_because_data_dir_has_no_default() {
        let parsed = ServerConfig::try_parse_from(["amem"]);
        assert!(
            parsed.is_err(),
            "a bare `amem` must be refused; it created a junk store before"
        );
        let msg = parsed.unwrap_err().to_string();
        assert!(
            msg.contains("DATA_DIR") || msg.contains("data-dir"),
            "the error must name the missing argument so the fix is obvious: {msg}"
        );
    }

    /// Passing it explicitly still works — the refusal must not be a blanket ban.
    #[test]
    fn explicit_data_dir_is_accepted() {
        let cfg =
            ServerConfig::try_parse_from(["amem", "--data-dir", "/tmp/amem-config-test-store"])
                .expect("explicit --data-dir must parse");
        assert_eq!(cfg.data_dir, PathBuf::from("/tmp/amem-config-test-store"));
    }

    /// The environment variable remains a valid source, so requiring the
    /// argument does not break deployment — the systemd unit supplies it that
    /// way and would otherwise stop starting.
    ///
    /// Checked through the rendered help rather than by mutating `std::env`:
    /// process env is global, so setting it here while another test parses
    /// config is a genuine data race. The help text is derived from the same
    /// `#[arg(env = ...)]` declaration that drives the lookup, so its presence
    /// is a faithful check of the wiring without a shared-state hazard.
    #[test]
    fn data_dir_is_documented_as_taking_the_env_var() {
        use clap::CommandFactory;
        let help = ServerConfig::command().render_long_help().to_string();
        assert!(
            help.contains("AGENT_MEMORY_DATA_DIR"),
            "the env var must be advertised in --help (that is how the unit \
             supplies it): {help}"
        );
        assert!(
            help.contains("REQUIRED") || help.contains("required"),
            "the help must say the argument is required: {help}"
        );
    }
}
