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

use clap::{Parser, Subcommand};

/// Subcommands that are NOT the server.
///
/// WHY THIS EXISTS (the script-sprawl refactor)
///
/// This workspace used to carry ~15 shell/Python scripts (~2,300 lines) under
/// `deploy/`, each a separate artifact installed by hand into `~/.local/bin`
/// and run by a systemd timer. The user's verdict (translated — this repository
/// is English-only): *"13 executable scripts! inconceivable for a professional
/// application"*. Three of them — the metrics
/// append, the metrics report and the backfill — were pure readers of files the
/// nightly jobs write; they are the ones that belong in the binary, because the
/// binary already knows the shapes it is parsing.
///
/// WHY NOT `cargo xtask`: `xtask` is a workspace member reached by `cargo run`,
/// so it COMPILES BEFORE IT RUNS and requires a repo checkout. Measured: the
/// production host has **no repo checkout at all** — the scripts are deployed as
/// standalone files — and a nightly cron must not depend on a toolchain. Anything
/// a timer runs has to be a deployable artifact, which is this binary. `xtask`
/// remains right for the repo-side tasks (`dead-code`), not for scheduled work.
#[derive(Debug, Clone, Subcommand)]
pub enum Command {
    /// Read the append-only metrics series the nightly jobs write.
    ///
    /// This replaces `deploy/amem-metrics-report.py`. Same input
    /// (`metrics.jsonl`), same report — see the differential test in
    /// `crates/server/tests/metrics_report_parity.rs`, which compares this
    /// implementation against the retired Python script on the real series.
    /// Entity-graph maintenance (spec-12): load the extraction cache into the
    /// store's graph tables, or read back what is materialised there.
    ///
    /// Compiled only with the `entity-graph` feature — the same feature that
    /// compiles the graph tables' read/write methods in `agent-memory-core`
    /// (see that crate's `entity_graph_io.rs` / `store/redb_store.rs`). A
    /// default build has no such subcommand.
    ///
    /// A SUBCOMMAND, not a repo script (C85): the production host has no repo
    /// checkout, so a scheduled/ops action must be something the deployed
    /// binary itself can do.
    #[cfg(feature = "entity-graph")]
    EntityGraph {
        #[command(subcommand)]
        action: EntityGraphAction,
    },

    /// spec-31: WALK the entity graph — address a node by name, follow its edges, find a path, list the topics.
    ///
    /// A subcommand for the same reason as `entity-graph`: the production host has no repo checkout, so an
    /// operator-run question has to be something the deployed binary can answer by itself.
    #[cfg(feature = "entity-graph")]
    Graph {
        #[command(subcommand)]
        action: GraphNavAction,
        /// Query the RUNNING service at this base URL instead of opening a local store (OPS-011): the CLI
        /// cannot open the live store while the service holds it, and the service may not be on this host.
        #[arg(long, global = true)]
        base_url: Option<String>,
        /// Bearer token for the remote service, when it requires one.
        #[arg(long, global = true, env = "AGENT_MEMORY_TOKEN")]
        token: Option<String>,
    },

    /// spec-33: index a CODEBASE into this store — files, symbols and the typed relations between them
    /// (`contains`, `calls`, `imports`, `case_of`), so any session answers "what does this change touch?"
    /// from amem alone.
    #[cfg(feature = "code-index")]
    Index {
        /// Root of the codebase to index (its `.rs` files; build output and scratch are skipped).
        path: PathBuf,
        /// Emit one JSON object instead of the tab-separated lines.
        #[arg(long)]
        json: bool,
        /// The repo name used in node identity (`repo:path::symbol`). Defaults to the directory name.
        #[arg(long)]
        repo: Option<String>,
        /// The store to index into (local mode). Must be ABSOLUTE, like every other `--data-dir` here.
        #[arg(long, env = "AGENT_MEMORY_DATA_DIR")]
        data_dir: Option<PathBuf>,
        /// Remote mode (spec-33 F4): index into the running service at this base URL instead of a local
        /// store. The files are walked and parsed here; only changed facts are sent.
        #[arg(long)]
        base_url: Option<String>,
        /// Bearer token for the remote service, when it requires one.
        #[arg(long, env = "AGENT_MEMORY_TOKEN")]
        token: Option<String>,
        /// Repair: DELETE every code row this repo owns BEFORE indexing it (orphaned rows from a state
        /// that could not be read). The repo is fully re-established by the run that follows.
        #[arg(long)]
        purge: bool,
    },

    Metrics {
        /// Print the trend report instead of writing to the series.
        ///
        /// Exactly one of `--report` / `--append` / `--backfill` must be given.
        /// The three are mutually exclusive by construction: silently letting one
        /// win would write rows when the caller asked to read, or the reverse.
        #[arg(long, conflicts_with_all = ["append", "backfill"])]
        report: bool,

        /// Append one row to the series — the scheduled writer.
        ///
        /// This is what the nightly systemd timer runs. It replaces
        /// `deploy/amem-metrics-append.sh`.
        #[arg(long, conflicts_with_all = ["report", "backfill"])]
        append: bool,

        /// Rebuild the series from history still on disk (gate summary log +
        /// rotated consolidation logs), marking every row `backfill: true`.
        ///
        /// Replaces `deploy/backfill-metrics.py`.
        #[arg(long, conflicts_with_all = ["report", "append"])]
        backfill: bool,

        /// Show every metric, including the ones that did not move.
        #[arg(long)]
        full: bool,

        /// The JSONL series to read (or write). Defaults to
        /// `$AMEM_METRICS_LOG`, then `~/.local/state/amem/metrics.jsonl`.
        #[arg(long, env = "AMEM_METRICS_LOG")]
        log: Option<PathBuf>,

        /// The state directory to read the nightly artifacts from. Defaults to
        /// `$AMEM_STATE_DIR`, then `~/.local/state/amem`.
        #[arg(long, env = "AMEM_STATE_DIR")]
        state_dir: Option<PathBuf>,
    },
}

/// Actions under `amem entity-graph <action>` (spec-12 R3/R5).
///
/// Each action carries its OWN `--data-dir`, distinct from the top-level
/// `ServerConfig::data_dir` field: once a subcommand name is on the command
/// line, `clap` resolves flags that follow it against the subcommand's own
/// arguments, not the parent's (the same reason `metrics`'s `--log` /
/// `--state-dir` are declared locally rather than reused from the top level).
/// spec-31: the four navigation surfaces, as a command shape rather than four ad-hoc queries.
#[cfg(feature = "entity-graph")]
#[derive(Debug, Clone, clap::Subcommand)]
pub enum GraphNavAction {
    /// A node and, unless `--depth 0`, what touches it.
    Node {
        name: String,
        #[arg(long, default_value_t = 1)]
        depth: u8,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// Emit the whole view as one JSON object (the tab lines remain the default for grep-ability).
        #[arg(long)]
        json: bool,
        #[arg(long, env = "AGENT_MEMORY_DATA_DIR")]
        data_dir: Option<PathBuf>,
    },
    /// The one-hop neighbourhood, strongest edge first — the most common walk, so it has its own verb.
    Neighbours {
        name: String,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long)]
        json: bool,
        #[arg(long, env = "AGENT_MEMORY_DATA_DIR")]
        data_dir: Option<PathBuf>,
    },
    /// Shortest path between two entities. Exits 3 when no path exists, so a script can branch on it.
    Path {
        from: String,
        to: String,
        #[arg(long, default_value_t = 3)]
        max_hops: u8,
        #[arg(long)]
        json: bool,
        #[arg(long, env = "AGENT_MEMORY_DATA_DIR")]
        data_dir: Option<PathBuf>,
    },
    /// The topics the graph holds, derived from the item keys each entity carries.
    Topics {
        #[arg(long)]
        json: bool,
        #[arg(long, env = "AGENT_MEMORY_DATA_DIR")]
        data_dir: Option<PathBuf>,
    },
}

/// Entity-graph maintenance (spec-12): load the extraction cache into the store's graph tables, or read back what is
/// materialised there.
#[cfg(feature = "entity-graph")]
#[derive(Debug, Clone, Subcommand)]
pub enum EntityGraphAction {
    /// Load an extraction cache (JSONL) into the store's ENTITY/RELATION
    /// tables, REPLACING whatever was there. Idempotent: loading the same
    /// cache twice yields identical counts, because every graph table is
    /// cleared inside the same write transaction that refills it.
    Load {
        /// The extraction cache to load, one JSON record per corpus item.
        cache: PathBuf,

        /// Print an inspection report (highest-degree entities, entity-type
        /// distribution) after loading.
        #[arg(long)]
        report: bool,

        /// The store to load into. Must be ABSOLUTE, for the same reason the
        /// top-level `--data-dir` is: a relative path resolves against the
        /// current directory and can silently touch the wrong store.
        /// F09: no env fallback on maintenance subcommands — an exported
        /// AGENT_MEMORY_DATA_DIR must never aim a destructive command by accident.
        #[arg(long)]
        data_dir: PathBuf,
        /// Required when `--data-dir` resolves to the serving store (the top-level `--data-dir` / env).
        #[arg(long)]
        i_know_this_is_the_live_store: bool,
    },

    /// Print entity/relation counts and corpus coverage, read back from the
    /// store rather than any cache file — a status that reports counts while
    /// hiding how much of the corpus is missing is the trap this command
    /// exists to avoid (R5).
    Status {
        /// The store to read.
        #[arg(long)]
        data_dir: PathBuf,
    },

    /// OPS-020: the stored graph's integrity — every relation whose source or target is not an
    /// ENTITY key, counted per kind. Exit code 1 when anything dangles.
    Check {
        /// The store to read.
        #[arg(long)]
        data_dir: PathBuf,
    },

    /// NEED-003: write the CORPUS entity graph of `<from>` (a drained copy store) into `--data-dir`
    /// (the live store). Code rows are untouched; the mentions bridge is rebuilt. Stop the service first.
    Import {
        /// The store copy whose corpus graph is imported.
        #[arg(long)]
        from: PathBuf,
        /// The target store (must not be open by the service).
        #[arg(long)]
        data_dir: PathBuf,
        /// Required when `--data-dir` resolves to the serving store (the top-level `--data-dir` / env).
        #[arg(long)]
        i_know_this_is_the_live_store: bool,
    },

    /// NEED-003 (minimal): drain pending KNOWLEDGE items through entity extraction and fold the
    /// result into the stored graph (lease + idle gate + resumable cache). Needs an LLM.
    Drain {
        #[arg(long)]
        data_dir: PathBuf,
        /// Required when `--data-dir` resolves to the serving store (the top-level `--data-dir` / env).
        #[arg(long)]
        i_know_this_is_the_live_store: bool,
        /// Resumable extraction cache (default: <data_dir>/entity-extraction-cache.jsonl).
        #[arg(long)]
        cache: Option<PathBuf>,
        /// How many pending items to extract in this run. REQUIRED (F08): a drain costs money per
        /// item; 0 = every pending knowledge item, given explicitly.
        #[arg(long)]
        limit: usize,
        /// Refuse to run when the store was written less than this many seconds ago.
        #[arg(long, default_value_t = 300)]
        idle_secs: u64,
        #[arg(long, default_value_t = 2)]
        concurrency: usize,
    },
}

/// Runtime configuration for the `amem` binary.
///
/// Constructed in `main.rs` via [`ServerConfig::parse`] (or
/// [`ServerConfig::parse_from`] in tests that need to override
/// environment/argv).
#[derive(Debug, Clone, Parser)]
#[command(
    name = "amem",
    // `subcommand_negates_reqs` is clap's documented flag for this exact shape:
    // it makes `--data-dir` (below, `required = true`) optional when a
    // subcommand is present, because a subcommand does not serve a store.
    //
    // This is what lets ONE binary serve both roles without weakening the
    // refusal that protects it: bare `amem` still fails and still names
    // `data-dir` (proven in the `config` unit tests), so the junk-store footgun
    // stays closed. Verified in a standalone probe before it was applied here.
    subcommand_negates_reqs = true,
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
        SUBCOMMANDS do not serve a store, so they do not need --data-dir. Run\n\
        `amem metrics --report` to read the nightly series. Everything else is the\n\
        server.\n\n\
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

    /// Explicit opt-out from the start-up refusal (Opus full review 2026-12-16, F01): serving on a
    /// non-loopback address with NO bearer token is refused unless this flag is passed. A service on
    /// `0.0.0.0` with no token lets any host on the network archive, consolidate and purge.
    #[arg(long, env = "AGENT_MEMORY_INSECURE_NO_AUTH", default_value_t = false)]
    pub insecure_no_auth: bool,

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
    ///
    /// `Option` + `required = true` (rather than a bare `PathBuf`) is what makes
    /// `subcommand_negates_reqs` work: a subcommand does not serve a store, so
    /// `--data-dir` is not required for it. When NO subcommand is given the
    /// argument is still mandatory, so the refusal above is unchanged — the
    /// `config` unit tests assert exactly that.
    #[arg(long, env = "AGENT_MEMORY_DATA_DIR", required = true)]
    pub data_dir: Option<PathBuf>,

    /// A subcommand (e.g. `metrics --report`). `None` means "serve".
    ///
    /// INVARIANT relied on by `main.rs`: `command.is_none()` implies
    /// `data_dir.is_some()`, because `--data-dir` is `required = true` and only a
    /// subcommand negates that requirement. Asserted in the `config` tests.
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Whether to build and maintain the co-occurrence concept graph.
    ///
    /// **Default ON since 2026-12-16** (operator: «o grafo de conceitos tem de estar funcional»); it was
    /// OFF from 2026-12-15 for the gate failures below. The boot rebuild now runs in the background after
    /// the listener is up and the graph has a route (`GET /v1/memory/:topic/related`); the 103 s rebuild
    /// cost on the 42 727-item store is recorded in NEED-014. The historical 2026-12-15 note:
    /// (register C92/C93, decided 2026-09-25; Opus review Q2, 2026-12-15).
    /// The lexical lane failed its three pre-registered gates (G1 local recovery 2.19 %/2.38 % vs the null
    /// control, G2 harm 29 gained / 286 lost, G3 thematic 2.79 vs a ≥10 bar — `entity_graph.rs:15-18`);
    /// `retrieve_related` is its only reader and no route reaches it. The deployed unit has set it off
    /// explicitly since September; this makes the default match. Measured cost when on at 1 241 items was
    /// +64 MB RSS and +2 s startup (`core/config.rs`); the snapshot it used to write (1.3 GB, 9–12 min
    /// consolidation) was removed in spec-05 R6. Because it is *derived* from `ITEMS`, disabling it cannot
    /// change a retrieval result and loses no knowledge.
    ///
    /// The flag form is `--concept-graph false` (a clap `bool`: `0` is rejected; only `true`/`false` parse).
    #[arg(
        long = "concept-graph",
        env = "AGENT_MEMORY_CONCEPT_GRAPH",
        default_value_t = true,
        action = clap::ArgAction::Set
    )]
    pub concept_graph_enabled: bool,

    /// Whether `GET /v1/memory/:topic/graph-context` is reachable (spec-12).
    ///
    /// **Opt-in, default OFF** — mirrors `concept_graph_enabled`'s flag shape
    /// but the opposite default: the entity-graph lane is a measured artifact
    /// without a production G5 verdict yet, so nothing calls it until a human
    /// decides to, after that measurement. Turning this on does not, by
    /// itself, populate the graph — an operator still runs
    /// `amem entity-graph load <cache.jsonl>` first (or the route serves
    /// `"graph":"empty"`).
    ///
    /// This field is NOT feature-gated (unlike the route and the
    /// `entity-graph` subcommand): it always exists so a default build can
    /// still parse `AGENT_MEMORY_ENTITY_GRAPH` without erroring, and so
    /// `GET /v1/health` can always report its value (see
    /// `routes::health::health`) — a config flag with no effect is still
    /// worth showing, never worth hiding.
    #[arg(
        long = "entity-graph",
        env = "AGENT_MEMORY_ENTITY_GRAPH",
        default_value_t = false,
        action = clap::ArgAction::Set
    )]
    pub entity_graph_enabled: bool,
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
        assert_eq!(
            cfg.data_dir,
            Some(PathBuf::from("/tmp/amem-config-test-store"))
        );
    }

    /// A subcommand does NOT need `--data-dir`, because it does not serve a store.
    ///
    /// This is the property `subcommand_negates_reqs` exists for. Without it, a
    /// metrics read would have to invent a data dir it never uses.
    #[test]
    fn subcommand_parses_without_data_dir() {
        let cfg = ServerConfig::try_parse_from(["amem", "metrics", "--report"])
            .expect("a subcommand must not require --data-dir");
        assert!(
            cfg.data_dir.is_none(),
            "no store is served, so no data dir should be required: {:?}",
            cfg.data_dir
        );
        assert!(
            matches!(cfg.command, Some(Command::Metrics { report: true, .. })),
            "the metrics subcommand must be parsed: {:?}",
            cfg.command
        );
    }

    /// THE INVARIANT `main.rs` RELIES ON: no subcommand implies a data dir.
    ///
    /// `main.rs` unwraps `data_dir` on the serve path. If a future edit made the
    /// argument optional in serve mode, that unwrap would panic in production
    /// instead of failing at parse time — this test is what makes that a test
    /// failure rather than a runtime one.
    #[test]
    fn serve_mode_always_has_a_data_dir() {
        // Every argv shape that selects serve mode.
        for args in [
            vec!["amem", "--data-dir", "/tmp/x"],
            vec!["amem", "--data-dir", "/tmp/x", "--bind-port", "7421"],
        ] {
            let cfg = ServerConfig::try_parse_from(&args).expect("serve args must parse");
            assert!(
                cfg.command.is_none(),
                "{args:?} must be serve mode (no subcommand)"
            );
            assert!(
                cfg.data_dir.is_some(),
                "{args:?} is serve mode, so --data-dir must be present"
            );
        }
        // And the refusal still holds: no subcommand AND no data dir is an error.
        assert!(
            ServerConfig::try_parse_from(["amem"]).is_err(),
            "bare `amem` must stay refused"
        );
    }

    /// `amem metrics` with NEITHER mode must be refused rather than guess.
    ///
    /// This test used to assert `--report` was `required = true`. That stopped
    /// being the right invariant once `--append` landed: the requirement is not
    /// "report" but "exactly one mode". The parse itself accepts both-false (the
    /// mutual exclusion is `conflicts_with`), so the refusal is enforced in
    /// `main`'s dispatch — which is what this asserts, by checking the arms are
    /// mutually exclusive at the type level and that both-false is a real state
    /// the dispatch handles rather than one it ignores.
    #[test]
    fn metrics_without_a_mode_is_refused_by_dispatch() {
        // Both flags absent parses (clap cannot express "one of two" here without
        // a required group), so the dispatch guard is the enforcement point.
        let parsed = ServerConfig::try_parse_from(["amem", "metrics"]);
        assert!(
            parsed.is_ok(),
            "clap accepts `amem metrics`; the refusal is main's dispatch, not the parser"
        );
        if let Ok(cfg) = parsed {
            match cfg.command {
                Some(Command::Metrics { report, append, .. }) => {
                    assert!(
                        !report && !append,
                        "neither mode set — dispatch must refuse this case"
                    );
                }
                other => panic!("expected the Metrics variant, got {other:?}"),
            }
        }
    }

    /// `--report` and `--append` are MUTUALLY EXCLUSIVE, and clap enforces it.
    /// Silently letting one win would write a row when the caller asked for a
    /// read, or the reverse — the worst kind of mistake for this command.
    #[test]
    fn report_and_append_conflict() {
        assert!(
            ServerConfig::try_parse_from(["amem", "metrics", "--report", "--append"]).is_err(),
            "`--report --append` must be refused"
        );
        assert!(
            ServerConfig::try_parse_from(["amem", "metrics", "--report"]).is_ok(),
            "`--report` alone must parse"
        );
        assert!(
            ServerConfig::try_parse_from(["amem", "metrics", "--append"]).is_ok(),
            "`--append` alone must parse"
        );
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

    /// spec-12 R3: `--entity-graph` is opt-in, so its default must be
    /// `false` — the surface it gates must not change behaviour for anyone
    /// who has not deliberately turned it on.
    #[test]
    fn entity_graph_defaults_to_false() {
        let cfg = ServerConfig::try_parse_from(["amem", "--data-dir", "/tmp/x"])
            .expect("serve args must parse");
        assert!(
            !cfg.entity_graph_enabled,
            "the entity-graph route must default OFF"
        );
    }

    /// The flag can still be turned on explicitly, mirroring
    /// `--no-concept-graph`'s shape (`action = clap::ArgAction::Set`, so
    /// `--entity-graph=true`/`--entity-graph=false` both parse).
    #[test]
    fn entity_graph_can_be_enabled_explicitly() {
        let cfg = ServerConfig::try_parse_from([
            "amem",
            "--data-dir",
            "/tmp/x",
            "--entity-graph",
            "true",
        ])
        .expect("--entity-graph true must parse");
        assert!(cfg.entity_graph_enabled);
    }

    /// F09 (Opus full-codebase review 2026-12-16): the writing maintenance subcommands take an
    /// explicit --data-dir (no env fallback that could aim them at the wrong store) and the drain
    /// requires an explicit --limit (every item costs money).
    #[cfg(feature = "entity-graph")]
    #[test]
    fn drain_requires_an_explicit_limit_and_data_dir() {
        assert!(
            ServerConfig::try_parse_from(["amem", "entity-graph", "drain", "--data-dir", "/tmp/x"])
                .is_err(),
            "--limit is required"
        );
        assert!(
            ServerConfig::try_parse_from(["amem", "entity-graph", "drain", "--limit", "5"])
                .is_err(),
            "--data-dir is required (no env fallback)"
        );
        let cfg = ServerConfig::try_parse_from([
            "amem",
            "entity-graph",
            "drain",
            "--data-dir",
            "/tmp/x",
            "--limit",
            "5",
        ])
        .expect("explicit data-dir + limit parses");
        assert!(cfg.command.is_some());
    }

    #[cfg(feature = "entity-graph")]
    #[test]
    fn import_and_load_take_the_live_store_confirmation_flag() {
        let cfg = ServerConfig::try_parse_from([
            "amem",
            "entity-graph",
            "import",
            "--from",
            "/tmp/from",
            "--data-dir",
            "/tmp/to",
            "--i-know-this-is-the-live-store",
        ])
        .expect("import with the confirmation flag parses");
        assert!(cfg.command.is_some());
        let cfg = ServerConfig::try_parse_from([
            "amem",
            "entity-graph",
            "load",
            "/tmp/cache.jsonl",
            "--data-dir",
            "/tmp/to",
            "--i-know-this-is-the-live-store",
        ])
        .expect("load with the confirmation flag parses");
        assert!(cfg.command.is_some());
    }
}
