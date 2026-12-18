//! `amem job no-loss-gate` — reachability gate over a COPY of the live store.
//!
//! Port of `deploy/no-loss-gate.sh` + `crates/core/examples/no_loss_gate.rs` into the binary:
//! refuses a missing/too-small store (stale/wrong store guard), copies `agent-memory.redb`,
//! `fulltext/` and `llm-config.json` to a scratch directory (redb is single-writer), probes every
//! item with a query built from its own rarest terms through the real retrieval path, and fails
//! when `unreachable_rate > threshold` (default 0.17). Exit codes: 0 pass · 1 regression ·
//! 2 setup error (store missing/too small/copy failed/empty corpus) · 3 probe error.

use crate::job::backup_io::FileCopier as _;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub struct Args {
    pub data_dir: Option<PathBuf>,
    pub state_dir: Option<PathBuf>,
}

const DEFAULT_MIN_REDB_SIZE: u64 = 17_379_328;
const DEFAULT_THRESHOLD: f64 = 0.17;
const DEFAULT_K: usize = 10;
const DEFAULT_TERMS: usize = 2;

fn now_utc() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn append(path: &Path, line: &str) {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(f, "{line}");
    }
}

fn env_str(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn env_u64(name: &str, default: u64) -> u64 {
    env_str(name)
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

fn env_f64(name: &str, default: f64) -> f64 {
    env_str(name)
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

fn env_usize(name: &str, default: usize) -> usize {
    env_str(name)
        .and_then(|v| v.trim().parse().ok())
        .filter(|n| *n > 0)
        .unwrap_or(default)
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
}

/// Scratch directory under the system temp dir, removed on drop (the script's `mktemp -d` +
/// `trap cleanup EXIT`).
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> std::io::Result<Self> {
        let base = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = base.join(format!("amem-no-loss-gate.{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }
    fn dir(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Telemetry rows (`workspace/activity/*`) are not knowledge: they are the agent's own
/// tool-call ledger (Opus context-quality review 2026-12-17: the live gate population is ~91 %
/// telemetry). The gate keeps its whole-corpus criterion and ALSO fails when the knowledge-only
/// rate exceeds the threshold (stricter, never looser).
/// Knowledge-only (total, unreachable, rate) from the probe results; pure so it is testable.
pub fn knowledge_stats(results: &[(String, String, bool)]) -> (usize, usize, f64) {
    let (mut total, mut unreachable) = (0usize, 0usize);
    for (key, _query, is_unreachable) in results {
        if is_knowledge(key) {
            total += 1;
            if *is_unreachable {
                unreachable += 1;
            }
        }
    }
    let rate = if total == 0 {
        0.0
    } else {
        unreachable as f64 / total as f64
    };
    (total, unreachable, rate)
}

include!("no_loss_gate_parts/outcome.rs");
include!("no_loss_gate_parts/probe_path.rs");

/// Regression decision kept pure for tests: true when rate strictly exceeds the threshold.
pub fn is_regression(rate: f64, threshold: f64) -> bool {
    rate > threshold
}

/// The stale-store guard: a redb below this size is refused (it looks like a wrong/empty store).
pub fn size_guard_ok(size: u64, min: u64) -> bool {
    size >= min
}

/// Recursively copy a directory (fulltext index). Returns the number of files copied.
fn copy_dir(from: &Path, to: &Path) -> std::io::Result<usize> {
    std::fs::create_dir_all(to)?;
    let mut n = 0usize;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let dst = to.join(entry.file_name());
        if ty.is_dir() {
            n += copy_dir(&entry.path(), &dst)?;
        } else {
            std::fs::copy(entry.path(), &dst)?;
            n += 1;
        }
    }
    Ok(n)
}

fn log_both(log: &Path, summary: &Path, msg: &str, summary_line: Option<&str>) {
    let line = format!("{} {msg}", now_utc());
    append(log, &line);
    eprintln!("{line}");
    if let Some(s) = summary_line {
        append(summary, &format!("{} {s}", now_utc()));
    }
}

pub async fn run(args: Args) -> i32 {
    let data_dir = args
        .data_dir
        .or_else(|| env_str("AMEM_DATA_DIR").map(PathBuf::from))
        .unwrap_or_else(|| home().join(".local/share/amem/data/rest"));
    let state_dir = args
        .state_dir
        .unwrap_or_else(crate::metrics_append::default_state_dir);
    let log = env_str("AMEM_GATE_LOG")
        .map(PathBuf::from)
        .unwrap_or_else(|| state_dir.join("no-loss-gate.log"));
    let summary = env_str("AMEM_GATE_SUMMARY")
        .map(PathBuf::from)
        .unwrap_or_else(|| state_dir.join("no-loss-gate-summary.log"));
    let min_size = env_u64("AMEM_GATE_MIN_REDB_SIZE", DEFAULT_MIN_REDB_SIZE);
    let threshold = env_f64("AMEM_GATE_THRESHOLD", DEFAULT_THRESHOLD);
    let k = env_usize("AMEM_GATE_K", DEFAULT_K);
    let terms_per_query = env_usize("AMEM_GATE_TERMS", DEFAULT_TERMS);

    let redb = data_dir.join("agent-memory.redb");
    let size = match std::fs::metadata(&redb) {
        Ok(m) => m.len(),
        Err(_) => {
            log_both(
                &log,
                &summary,
                &format!("ERROR: store not found: {}", redb.display()),
                None,
            );
            return 2;
        }
    };
    if !size_guard_ok(size, min_size) {
        log_both(
            &log,
            &summary,
            &format!(
                "ERROR: REGRESSION GUARD: {} is {size} bytes, below the minimum {min_size} — this looks like a STALE/wrong store, refusing to measure it",
                redb.display()
            ),
            None,
        );
        return 2;
    }

    let scratch = match Scratch::new() {
        Ok(d) => d,
        Err(e) => {
            log_both(&log, &summary, &format!("ERROR: mktemp failed: {e}"), None);
            return 2;
        }
    };
    // spec-41: sparse-aware copy + free-space guard on the scratch filesystem.
    if let Err(reason) = crate::job::backup_io::guard_dir(scratch.dir(), &redb) {
        log_both(&log, &summary, &format!("ERROR: {reason}"), None);
        return 2;
    }
    if let Err(e) = crate::job::backup_io::StdSparseCopier::default()
        .copy_sparse(&redb, &scratch.dir().join("agent-memory.redb"))
    {
        log_both(
            &log,
            &summary,
            &format!("ERROR: copy of store failed: {e}"),
            None,
        );
        return 2;
    }
    let fulltext = data_dir.join("fulltext");
    if !fulltext.is_dir() {
        log_both(
            &log,
            &summary,
            &format!(
                "ERROR: fulltext/ missing from {} — copying the .redb alone gives an empty keyword index and an invalid reading",
                data_dir.display()
            ),
            None,
        );
        return 2;
    }
    if let Err(e) = copy_dir(&fulltext, &scratch.dir().join("fulltext")) {
        log_both(
            &log,
            &summary,
            &format!("ERROR: copy of fulltext failed: {e}"),
            None,
        );
        return 2;
    }
    let llm_cfg = data_dir.join("llm-config.json");
    if llm_cfg.is_file() {
        let _ = std::fs::copy(&llm_cfg, scratch.dir().join("llm-config.json"));
    }

    // The probe runs against the COPY through the real retrieval path (same embedder as prod).
    let outcome = probe_copy(scratch.dir(), k, terms_per_query).await;
    let ProbeStats {
        total,
        hit,
        sibling,
        unreachable,
        skipped,
        rate,
        mean_hit_rank: _mean_rank,
        details,
        k_total,
        k_unreachable,
        k_rate,
    } = match outcome {
        Ok(v) => v,
        Err(e) => {
            log_both(
                &log,
                &summary,
                &format!("ERROR: probe exited 3: {e}"),
                Some("ERROR probe_exit=3"),
            );
            return 3;
        }
    };
    let knowledge_regression = k_total > 0 && is_regression(k_rate, threshold);
    if is_regression(rate, threshold) || knowledge_regression {
        log_both(
            &log,
            &summary,
            &format!(
                "REGRESSION: unreachable_rate={rate:.6} knowledge_rate={k_rate:.6} > threshold={threshold} (total={total} hit={hit} sibling={sibling} unreachable={unreachable} skipped={skipped} knowledge_total={k_total} knowledge_unreachable={k_unreachable})"
            ),
            Some(&outcome_summary(&OutcomeSummary {
                kind: "REGRESSION",
                rate,
                k_rate,
                threshold,
                total,
                unreachable,
                k_total,
                k_unreachable,
            })),
        );
        eprintln!("{}", failure_headline(rate, k_rate, threshold));
        eprintln!(
            "   total={total} hit={hit} sibling={sibling} unreachable={unreachable} skipped={skipped}"
        );
        eprintln!("   unreachable items:");
        for d in &details {
            eprintln!("  {d}");
        }
        1
    } else {
        log_both(
            &log,
            &summary,
            &format!(
                "ok: unreachable_rate={rate:.6} knowledge_rate={k_rate:.6} <= threshold={threshold} (total={total} hit={hit} sibling={sibling} unreachable={unreachable} skipped={skipped} knowledge_total={k_total} knowledge_unreachable={k_unreachable})"
            ),
            Some(&outcome_summary(&OutcomeSummary {
                kind: "ok",
                rate,
                k_rate,
                threshold,
                total,
                unreachable,
                k_total,
                k_unreachable,
            })),
        );
        println!(
            "no-loss gate PASSED: unreachable_rate={rate:.6} knowledge_rate={k_rate:.6} <= threshold={threshold}"
        );
        println!(
            "  total={total} hit={hit} sibling={sibling} unreachable={unreachable} skipped={skipped} knowledge_total={k_total} knowledge_unreachable={k_unreachable}"
        );
        0
    }
}

struct ProbeStats {
    total: usize,
    hit: usize,
    sibling: usize,
    unreachable: usize,
    skipped: usize,
    rate: f64,
    mean_hit_rank: f64,
    details: Vec<String>,
    k_total: usize,
    k_unreachable: usize,
    k_rate: f64,
}

async fn probe_copy(dir: &Path, k: usize, terms_per_query: usize) -> Result<ProbeStats, String> {
    use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
    use agent_memory_core::embedder::{Embedder, FastEmbedEmbedder};
    use agent_memory_core::eval::{
        ProbeOutcome, document_frequencies, no_loss_probe_with_df, rarest_terms,
    };
    use agent_memory_core::graph_lane::load_corpus;
    use agent_memory_core::memory::AgentMemory;

    let (items, excluded_inbox) = probe_population(load_corpus(dir));
    if excluded_inbox > 0 {
        tracing::info!(
            excluded_inbox_items = excluded_inbox,
            "no-loss probe: inbox excluded (DEF-066)"
        );
    }
    if items.is_empty() {
        return Err(format!(
            "0 items loaded from {} — refusing to probe an empty store copy",
            dir.display()
        ));
    }
    let embedder = tokio::task::block_in_place(FastEmbedEmbedder::default_model)
        .map_err(|e| format!("embedder model: {e}"))?;
    let dim = embedder.dimension();
    let embedder: Box<dyn Embedder> = Box::new(embedder);
    let config = MemoryConfig {
        data_dir: dir.to_path_buf(),
        embedding_dim: dim,
        calibration_sample_size: 256,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: false,
    };
    let mem = AgentMemory::new(config, embedder)
        .await
        .map_err(|e| format!("open copy: {e}"))?;
    let df = document_frequencies(&items);
    let mut cache: HashMap<(String, bool), Vec<String>> = HashMap::new();
    for item in &items {
        let terms = rarest_terms(item, &df, terms_per_query);
        if terms.is_empty() {
            continue;
        }
        let query = terms.join(" ");
        let cache_key = probe_cache_key(&query, &item.key);
        if cache.contains_key(&cache_key) {
            continue;
        }
        let include_telemetry = cache_key.1;
        let got = mem
            .retrieve_semantic_with(None, &query, k, include_telemetry)
            .await
            .map_err(|e| format!("retrieve: {e}"))?
            .into_iter()
            .map(|(i, _)| i.key)
            .collect::<Vec<_>>();
        cache.insert(cache_key, got);
    }
    let report = no_loss_probe_with_df(&items, &df, k, terms_per_query, |item, q, _k| {
        cache
            .get(&probe_cache_key(q, &item.key))
            .cloned()
            .unwrap_or_default()
    });
    let details: Vec<String> = report
        .results
        .iter()
        .filter(|r| r.outcome == ProbeOutcome::Unreachable)
        .map(|r| format!("{} q={:?} -> {:?}", r.key, r.query, r.returned))
        .collect();
    let triples: Vec<(String, String, bool)> = report
        .results
        .iter()
        .map(|r| {
            (
                r.key.clone(),
                r.query.clone(),
                r.outcome == ProbeOutcome::Unreachable,
            )
        })
        .collect();
    let knowledge = knowledge_stats(&triples);
    Ok(ProbeStats {
        total: report.total(),
        hit: report.hit,
        sibling: report.sibling,
        unreachable: report.unreachable,
        skipped: report.skipped,
        rate: report.unreachable_rate(),
        mean_hit_rank: report.mean_hit_rank,
        details,
        k_total: knowledge.0,
        k_unreachable: knowledge.1,
        k_rate: knowledge.2,
    })
}

#[cfg(test)]
#[path = "no_loss_gate_tests.rs"]
mod tests;
