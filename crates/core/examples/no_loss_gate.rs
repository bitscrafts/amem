//! CI no-loss gate: run `eval::no_loss_probe` against a store COPY over the
//! real production retrieval path (`AgentMemory::retrieve_semantic`, the same
//! `FastEmbedEmbedder` model production loads) and print machine-parsable
//! `key<TAB>value` lines so `deploy/no-loss-gate.sh` can compare
//! `unreachable_rate` against a threshold.
//!
//! Usage:
//!   cargo run --release -p agent-memory-core --features fastembed-onnx \
//!     --example no_loss_gate -- <data_dir_copy> [k] [terms_per_query]
//!
//! Point this at a COPY of the store, never the live one: redb is
//! single-writer and the running `amem` service holds the live data dir open.
//!
//! WHAT THIS MEASURES (and does not): `no_loss_probe` checks REACHABILITY —
//! whether an item can be found at all by a query built from its own
//! vocabulary — not usefulness, ranking quality, or relevance. See the module
//! docs in `crates/core/src/eval.rs`.

use std::collections::HashMap;
use std::path::PathBuf;

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::{Embedder, FastEmbedEmbedder};
use agent_memory_core::eval::{ProbeOutcome, document_frequencies, no_loss_probe, rarest_terms};
use agent_memory_core::graph_lane::load_corpus;
use agent_memory_core::memory::AgentMemory;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let dir = args
        .next()
        .expect("usage: no_loss_gate <data_dir_copy> [k] [terms_per_query]");
    let k: usize = args
        .next()
        .map(|s| s.parse().expect("k must be a positive integer"))
        .unwrap_or(10);
    let terms_per_query: usize = args
        .next()
        .map(|s| {
            s.parse()
                .expect("terms_per_query must be a positive integer")
        })
        .unwrap_or(2);

    let data_dir = PathBuf::from(&dir);
    let items = load_corpus(&data_dir);
    if items.is_empty() {
        eprintln!(
            "ERROR: 0 items loaded from {} — refusing to probe an empty or wrong store copy",
            data_dir.display()
        );
        std::process::exit(2);
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()?;

    let report = rt.block_on(async {
        let embedder = tokio::task::block_in_place(FastEmbedEmbedder::default_model)?;
        let dim = embedder.dimension();
        let embedder: Box<dyn Embedder> = Box::new(embedder);

        let config = MemoryConfig {
            data_dir: data_dir.clone(),
            embedding_dim: dim,
            calibration_sample_size: 256,
            vector_backend: VectorBackendKind::Hnsw,
            // retrieve_semantic never consults the concept graph (its only
            // caller, retrieve_related, is unrouted) — building it here would
            // cost ~1.5GB RSS and most of the runtime for zero effect on this
            // measurement.
            concept_graph_enabled: false,
        };
        let mem = AgentMemory::new(config, embedder).await?;

        // Precompute retrieval for every distinct probe query, keyed by the
        // EXACT string `no_loss_probe` derives internally (same
        // `document_frequencies` + `rarest_terms` over the same items and
        // `terms_per_query`), so the closure handed to `no_loss_probe` below
        // can stay synchronous.
        let df = document_frequencies(&items);
        let mut cache: HashMap<String, Vec<String>> = HashMap::new();
        for item in &items {
            let terms = rarest_terms(item, &df, terms_per_query);
            if terms.is_empty() {
                continue;
            }
            let query = terms.join(" ");
            if cache.contains_key(&query) {
                continue; // identical derived query already probed
            }
            let got = mem
                .retrieve_semantic(None, &query, k)
                .await?
                .into_iter()
                .map(|(i, _)| i.key)
                .collect::<Vec<_>>();
            cache.insert(query, got);
        }

        Ok::<_, anyhow::Error>(no_loss_probe(&items, k, terms_per_query, |q, _k| {
            cache.get(q).cloned().unwrap_or_default()
        }))
    })?;

    println!("total\t{}", report.total());
    println!("hit\t{}", report.hit);
    println!("sibling\t{}", report.sibling);
    println!("unreachable\t{}", report.unreachable);
    println!("skipped\t{}", report.skipped);
    println!("unreachable_rate\t{:.6}", report.unreachable_rate());
    println!("mean_hit_rank\t{:.3}", report.mean_hit_rank);

    if report.unreachable > 0 {
        eprintln!("\n-- unreachable items --");
        for r in report
            .results
            .iter()
            .filter(|r| r.outcome == ProbeOutcome::Unreachable)
        {
            eprintln!("  {} q={:?} -> {:?}", r.key, r.query, r.returned);
        }
    }

    Ok(())
}
