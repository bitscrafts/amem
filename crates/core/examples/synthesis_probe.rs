//! spec-07 (register C39 stage 6) R17: measure `AgentMemory::run_synthesis`
//! against a store COPY — cluster selection (dry run) or a full run through
//! the real `LlmEnhancer` plus before/after reachability (E0-E2 evidence).
//!
//! Usage:
//!   cargo run --release -p agent-memory-core --features fastembed-onnx,llm \
//!     --example synthesis_probe -- <data_dir_copy> [--dry-run]
//!
//! Point this at a COPY of the store, never the live one — same rule as
//! `no_loss_gate.rs` (redb is single-writer; `--dry-run` never writes, but
//! the full run does).
//!
//! `--dry-run`: print `select_clusters` at every depth — every candidate
//! cluster, `too_common`/`overlapping`/`malformed_depth`, and how many
//! candidates already have a live item at their `synthesis_key` (would be
//! skipped as `skipped_existing`). No LLM call, no write.
//!
//! Full run: P0 (no_loss_probe over the pre-existing corpus) -> one
//! `run_synthesis` pass through the copy's `llm-config.json` -> P1 (the SAME
//! pre-existing population, re-probed after the write) and P2 (pre plus
//! whatever was written). Comparing P0 to P1 over the identical population
//! isolates the one real risk this spec calls out: a synthesis displacing
//! its own sources from the top-k (its `cites:` tags echo the sources'
//! vocabulary almost exactly). P2 is reported but is trivially low by
//! construction (a synthesis is a near-guaranteed hit for its own unique
//! tags) — never read it as an improvement.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::{Embedder, FastEmbedEmbedder};
use agent_memory_core::eval::{NoLossReport, document_frequencies, no_loss_probe, rarest_terms};
use agent_memory_core::graph_lane::load_corpus;
use agent_memory_core::llm::LlmConfig;
use agent_memory_core::llm::validator::{ConsolidationEnhancer, LlmEnhancer};
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::synthesis::{MAX_SYNTHESIS_DEPTH, select_clusters, synthesis_key};
use agent_memory_core::types::MemoryItem;

const K: usize = 10;
const TERMS_PER_QUERY: usize = 2;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let dir = args
        .next()
        .expect("usage: synthesis_probe <data_dir_copy> [--dry-run]");
    let dry_run = matches!(args.next().as_deref(), Some("--dry-run"));
    let data_dir = PathBuf::from(&dir);

    // Read the pre-existing corpus through its own short-lived `RedbStore`
    // handle (dropped before `AgentMemory::new` opens the same directory
    // below) — the same sequential-open pattern `no_loss_gate.rs` uses.
    let pre = load_corpus(&data_dir);
    if pre.is_empty() {
        eprintln!(
            "ERROR: 0 items loaded from {} — refusing to probe an empty or wrong store copy",
            data_dir.display()
        );
        std::process::exit(2);
    }
    println!("pre_items\t{}", pre.len());

    if dry_run {
        print_dry_run(&pre);
        return Ok(());
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()?;
    rt.block_on(run_full(data_dir, pre))
}

// ---------------------------------------------------------------------------
// --dry-run: pure cluster selection, no store writes, no LLM
// ---------------------------------------------------------------------------

fn print_dry_run(pre: &[MemoryItem]) {
    let live_keys: HashSet<&str> = pre.iter().map(|i| i.key.as_str()).collect();
    for depth in 1..=MAX_SYNTHESIS_DEPTH {
        let sel = select_clusters(pre, depth);
        println!("depth\t{depth}");
        println!("  too_common\t{}", sel.too_common);
        println!("  overlapping\t{}", sel.overlapping);
        println!("  malformed_depth\t{}", sel.malformed_depth);
        let mut existing_key_skips = 0usize;
        for c in &sel.clusters {
            let key = synthesis_key(c);
            let exists = live_keys.contains(key.as_str());
            if exists {
                existing_key_skips += 1;
            }
            let member_keys: Vec<&str> = c.members.iter().map(|m| m.key.as_str()).collect();
            println!(
                "  cluster\t{}\t{}\t{}\t{}\t{}{}",
                c.topic,
                c.concept,
                c.depth,
                c.members.len(),
                member_keys.join(","),
                if exists { "\t(existing)" } else { "" }
            );
        }
        println!("  existing_key_skips\t{existing_key_skips}");
    }
}

// ---------------------------------------------------------------------------
// Full run: P0 -> run_synthesis -> P1/P2
// ---------------------------------------------------------------------------

async fn run_full(data_dir: PathBuf, pre: Vec<MemoryItem>) -> anyhow::Result<()> {
    let embedder = tokio::task::block_in_place(FastEmbedEmbedder::default_model)?;
    let dim = embedder.dimension();
    let embedder: Box<dyn Embedder> = Box::new(embedder);

    let config = MemoryConfig {
        data_dir: data_dir.clone(),
        embedding_dim: dim,
        calibration_sample_size: 256,
        vector_backend: VectorBackendKind::Hnsw,
        // run_synthesis never consults the concept graph — same rationale
        // as no_loss_gate.rs.
        concept_graph_enabled: false,
    };
    let memory = AgentMemory::new(config, embedder).await?;

    let cfg = LlmConfig::load_from_dir(&data_dir)?.ok_or_else(|| {
        anyhow::anyhow!(
            "no llm-config.json found in {} — cannot run the LLM synthesiser",
            data_dir.display()
        )
    })?;
    let enhancer = LlmEnhancer::new(cfg)?;

    let p0 = probe(&memory, &pre).await?;
    print_probe("P0", &p0);

    let synth_outcome = memory.run_synthesis(&enhancer).await;
    let calls_made = ConsolidationEnhancer::calls_made(&enhancer);
    println!("llm_calls_made\t{calls_made}");

    let mut written_keys: Vec<String> = Vec::new();
    match &synth_outcome {
        Ok(report) => {
            println!("synthesis_report\t{report:?}");
            written_keys = report.written_keys.clone();
        }
        Err(e) => {
            // R11: `Error::SynthesisFailed`'s `detail` already carries every
            // `SynthesisReport` counter as `name=value` pairs — the only
            // shape available on this path (the error variant does not
            // carry the structured report), printed raw per G13.
            println!("synthesis_error\t{e}");
        }
    }

    let mut post = pre.clone();
    for key in &written_keys {
        if let Some(item) = memory.get_item(key).await? {
            let cites: Vec<&str> = item
                .metadata
                .tags
                .iter()
                .filter(|t| t.starts_with("cites:"))
                .map(|s| s.as_str())
                .collect();
            println!(
                "written\t{}\t{}\t{}",
                item.key,
                cites.join(","),
                item.content
            );
            post.push(item);
        }
    }

    let p1 = probe(&memory, &pre).await?;
    print_probe("P1", &p1);
    let p2 = probe(&memory, &post).await?;
    print_probe("P2", &p2);

    print_flips(&p0, &p1);

    Ok(())
}

/// Run `no_loss_probe` over `items` against the live `memory` handle's
/// `retrieve_semantic`, precomputing one retrieval per distinct derived
/// query (same caching approach as `no_loss_gate.rs`, needed because
/// `no_loss_probe`'s injected `retrieve` closure must be synchronous).
async fn probe(memory: &AgentMemory, items: &[MemoryItem]) -> anyhow::Result<NoLossReport> {
    let df = document_frequencies(items);
    let mut cache: HashMap<String, Vec<String>> = HashMap::new();
    for item in items {
        let terms = rarest_terms(item, &df, TERMS_PER_QUERY);
        if terms.is_empty() {
            continue;
        }
        let query = terms.join(" ");
        if cache.contains_key(&query) {
            continue;
        }
        let got = memory
            .retrieve_semantic(None, &query, K)
            .await?
            .into_iter()
            .map(|(i, _)| i.key)
            .collect::<Vec<_>>();
        cache.insert(query, got);
    }
    Ok(no_loss_probe(items, K, TERMS_PER_QUERY, |q, _k| {
        cache.get(q).cloned().unwrap_or_default()
    }))
}

fn print_probe(label: &str, r: &NoLossReport) {
    println!("{label}_total\t{}", r.total());
    println!("{label}_hit\t{}", r.hit);
    println!("{label}_sibling\t{}", r.sibling);
    println!("{label}_unreachable\t{}", r.unreachable);
    println!("{label}_skipped\t{}", r.skipped);
    println!("{label}_unreachable_rate\t{:.6}", r.unreachable_rate());
}

/// Every `pre` item whose probe outcome changed between P0 and P1 — the
/// direct evidence for E2's "every flip listed" requirement.
fn print_flips(p0: &NoLossReport, p1: &NoLossReport) {
    let before: HashMap<&str, &agent_memory_core::eval::ProbeResult> =
        p0.results.iter().map(|r| (r.key.as_str(), r)).collect();
    for after in &p1.results {
        if let Some(b) = before.get(after.key.as_str())
            && b.outcome != after.outcome
        {
            println!(
                "flip\t{}\tp0={:?}\tp1={:?}\tquery={:?}\tp0_returned={:?}\tp1_returned={:?}",
                after.key, b.outcome, after.outcome, after.query, b.returned, after.returned
            );
        }
    }
}
