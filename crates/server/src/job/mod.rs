//! `amem job …` — scheduled operational jobs that used to be shell scripts.
//!
//! The production host has no repo checkout (same rule as the `metrics` and
//! `entity-graph` subcommands): a nightly timer runs a deployable artefact, so
//! the job logic lives in this binary. Each job keeps the shell script's exit
//! codes and state files so the timers and downstream readers do not change
//! meaning.

pub mod backup;
pub mod backup_io;
pub mod backup_snapshot;
pub mod canary;
#[cfg(feature = "code-index")]
pub mod code_refresh;
pub mod compact;
pub mod consolidate;
pub mod consolidate_health;
pub mod dispatch;
pub mod no_loss_gate;

use clap::Subcommand;

/// Subcommands under `amem job`.
#[derive(Debug, Clone, Subcommand)]
pub enum JobAction {
    /// Nightly consolidation: POST /v1/memory/consolidate to the running service,
    /// rotate the JSONL log (keep N gzip generations), append a one-line summary,
    /// preserve at most N error bodies. Replaces `amem-consolidate-cron.sh`.
    Consolidate {
        /// Base URL of the running service (loopback by default; the job never
        /// opens the store itself — the service is the single writer).
        #[arg(long, env = "AMEM_URL", default_value = "http://127.0.0.1:7420")]
        url: String,
        /// Bearer token for the service (falls back to AGENT_MEMORY_BEARER_TOKEN
        /// and to the token in the bearer env file).
        #[arg(long, env = "AGENT_MEMORY_TOKEN")]
        token: Option<String>,
        /// State directory for logs/summaries/error bodies (default
        /// `$AMEM_STATE_DIR` or `~/.local/state/amem`).
        #[arg(long, env = "AMEM_STATE_DIR")]
        state_dir: Option<std::path::PathBuf>,
    },
    /// Store snapshots (redb + fulltext + llm-config) with MANIFEST.sha256 checksums, daily (7)
    /// and weekly (4, Sunday) retention, `--list`, `--verify` and `--verify-only <generation>`
    /// (restore into a scratch dir, serve on a spare loopback port, compare live_items).
    /// Replaces `deploy/cron/amem-backup.sh`.
    Backup {
        #[arg(long, env = "AMEM_DATA_DIR")]
        data_dir: Option<std::path::PathBuf>,
        #[arg(long, env = "AMEM_BACKUP_ROOT")]
        backup_root: Option<std::path::PathBuf>,
        /// List generations (name, size, items) and exit.
        #[arg(long)]
        list: bool,
        /// Verify the new snapshot after taking it.
        #[arg(long)]
        verify: bool,
        /// Verify one existing generation and exit.
        #[arg(long)]
        verify_only: Option<String>,
        #[arg(long, env = "AMEM_URL", default_value = "http://127.0.0.1:7420")]
        url: String,
        #[arg(long, env = "AGENT_MEMORY_TOKEN")]
        token: Option<String>,
    },
    /// Reachability gate over a COPY of the store: probe every item with a query from its own
    /// rarest terms; fails when unreachable_rate > threshold (env AMEM_GATE_THRESHOLD, 0.17).
    /// Exit 0 pass · 1 regression · 2 setup error · 3 probe error. Replaces
    /// `deploy/no-loss-gate.sh` + the `amem-no-loss-probe` example binary.
    NoLossGate {
        #[arg(long, env = "AMEM_DATA_DIR")]
        data_dir: Option<std::path::PathBuf>,
        #[arg(long, env = "AMEM_STATE_DIR")]
        state_dir: Option<std::path::PathBuf>,
    },
    /// Watches the last consolidation summary line: absolute failed-pass/provider-down
    /// conditions and > 3x against the recorded baseline. Exit 0 healthy/baseline, 1 ALERT,
    /// 2 could not evaluate. Replaces `deploy/consolidate-health.sh`.
    ConsolidateHealth {
        #[arg(long, env = "AMEM_STATE_DIR")]
        state_dir: Option<std::path::PathBuf>,
        /// Record the baseline without alerting.
        #[arg(long)]
        baseline: bool,
    },
    /// Live-service canary (the binary-side twin of `cargo xtask canary`): health identity and
    /// graph capability, graph-context with real entities, graph-lane, graph topics.
    Canary {
        #[arg(long, env = "AMEM_URL", default_value = "http://127.0.0.1:7420")]
        url: String,
        #[arg(long, env = "AGENT_MEMORY_TOKEN")]
        token: Option<String>,
        #[arg(long, env = "AMEM_TOPIC", default_value = "workspace")]
        topic: String,
    },
    /// Explicit in-place compaction of the live store via `POST /v1/store/compact` (DEF-054).
    /// Run after a large consolidation or when health shows redb_bytes growing (exit 0 ok ·
    /// 1 busy/refused · 2 transport error).
    Compact {
        #[arg(long, env = "AMEM_URL", default_value = "http://127.0.0.1:7420")]
        url: String,
        #[arg(long, env = "AGENT_MEMORY_TOKEN")]
        token: Option<String>,
    },
    /// spec-45: incremental refresh of the code graph — the graph follows every commit.
    /// With `--path <dir>` only that repository is refreshed; with no `--path` every repository in
    /// `code.repos` of the config file is refreshed. The remote index path hashes the tree and
    /// parses/sends only changed files (deletions included), so a run costs seconds.
    #[cfg(feature = "code-index")]
    CodeRefresh {
        #[arg(long, env = "AMEM_URL", default_value = "http://127.0.0.1:7420")]
        url: String,
        #[arg(long, env = "AGENT_MEMORY_TOKEN")]
        token: Option<String>,
        /// Repository root to refresh (repeatable). Overrides the config registry.
        #[arg(long = "path")]
        paths: Vec<std::path::PathBuf>,
        /// Repo name when refreshing a single --path (defaults to the directory name).
        #[arg(long)]
        repo: Option<String>,
        #[arg(long, env = "AMEM_CONFIG")]
        config: Option<std::path::PathBuf>,
        #[arg(long, env = "AMEM_STATE_DIR")]
        state_dir: Option<std::path::PathBuf>,
    },
}
