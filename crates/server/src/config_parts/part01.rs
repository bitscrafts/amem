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
        /// Extra directory name or repo-relative prefix to skip (repeatable), on top of `.gitignore`
        /// and the built-in skip list (spec-43). E.g. `--exclude _repos --exclude scratch`.
        #[arg(long = "exclude")]
        exclude: Vec<String>,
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

    /// Configuration file utilities: show the effective settings with their origins (secrets
    /// redacted) or validate `amem.json` without starting the server.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },

    /// Scheduled operational jobs (the nightly timers run these; no shell script on the host).
    Job {
        #[command(subcommand)]
        action: crate::job::JobAction,
    },
    /// Offline store maintenance against a store FILE (the service must be stopped).
    Store {
        #[command(subcommand)]
        action: StoreAction,
    },
}

/// Subcommands under `amem store` (spec-42).
#[derive(Debug, Clone, Subcommand)]
pub enum StoreAction {
    /// Rebuild a store file into a fresh one: copy every table in key order, then prove equality
    /// with the per-table digest gate (spec-41). Never overwrites --dst and never swaps files.
    Rebuild {
        /// Absolute path of the existing source store file (e.g. the live agent-memory.redb).
        #[arg(long)]
        src: PathBuf,
        /// Absolute path of the NEW file to write (must not exist).
        #[arg(long)]
        dst: PathBuf,
        /// Rows per write transaction (default 10000).
        #[arg(long)]
        batch_rows: Option<usize>,
        /// Emit one JSON object instead of the tab-separated report.
        #[arg(long)]
        json: bool,
    },
}

/// Subcommands under `amem config`.
#[derive(Debug, Clone, Subcommand)]
pub enum ConfigAction {
    /// Print effective settings with the origin of each value; secrets are redacted.
    Show {
        #[arg(long)]
        json: bool,
        #[arg(long, env = "AMEM_CONFIG")]
        config: Option<PathBuf>,
    },
    /// Validate the config file (unknown keys, types, absolute data_dir); exits 2 on failure.
    Check {
        #[arg(long, env = "AMEM_CONFIG")]
        config: Option<PathBuf>,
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
