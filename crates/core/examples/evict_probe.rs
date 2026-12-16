//! evict_probe — spec-08 Part B (R15): the E0-E3 evidence instrument for
//! `AgentMemory::run_eviction`.
//!
//! Usage:
//!   cargo run --release -p agent-memory-core --features fastembed-onnx \
//!     --example evict_probe -- <source_data_dir> [--grace-days G]
//!
//! `G` defaults to `0` (every archived item is a candidate — the sweep's
//! worst case).
//!
//! WHAT THIS DOES (and why, in order)
//! -----------------------------------
//! 1. Validates `<source_data_dir>` without opening it (register C73:
//!    `redb::Database::create` rewrites metadata on open, so opening the
//!    live/source store — even read-only in intent — mutates it).
//! 2. Copies it into FOUR independent scratch dirs (`S1`-`S4`), never one.
//!    `retrieve_semantic` calls `note_surfaced` on every item it returns
//!    (spec-06), so a probe run changes the ranking the NEXT probe would
//!    measure; four disjoint copies keep E0/E2(pre)/E2(post)/E1 from
//!    perturbing one another.
//! 3. E0 on `S1`: an archive census, then `P_gate` — the exact
//!    `no_loss_gate.rs` computation (same embedder, same k, same terms),
//!    so it can be checked byte-for-byte against `deploy/no-loss-gate.sh`'s
//!    own run (`R0`). If the two disagree, this instrument is not measuring
//!    the same thing as the gate and must not be trusted (spec E0(b)).
//! 4. `U = L ∪ A` (live items plus archived-past-cutoff-and-not-live items);
//!    `P_pre` on `S2` over `U`, before any eviction.
//! 5. `run_eviction(G)` on `S3`, then `P_post` on `S3` over the SAME `U`.
//!    Returned keys are mapped `condensed/<k> -> <k>` before scoring: after
//!    eviction the body at `k` is gone and only `condensed/<k>` can be
//!    returned, so without the mapping every evicted item would show up as
//!    a guaranteed miss regardless of whether its condensation is actually
//!    findable.
//! 6. E1 on `S4`: run `consolidate()` with the default `evict_archived:
//!    false` and print `memories_hard_deleted` (must be 0) plus the
//!    `ARCHIVE` row count before/after (must not shrink) — the protection
//!    half of this spec, on real data.
//! 7. Prints every number raw and unsorted (G13) — no summaries, no
//!    conclusions. The orchestrator judges the evidence; this binary only
//!    produces it.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use agent_memory_core::MemoryItem;
use agent_memory_core::condense::{CONDENSED_KEY_PREFIX, condensed_key, is_condensation};
use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::consolidate::ConsolidateOptions;
use agent_memory_core::embedder::{Embedder, FastEmbedEmbedder};
use agent_memory_core::eval::{
    NoLossReport, ProbeOutcome, document_frequencies, no_loss_probe, rarest_terms,
};
use agent_memory_core::graph_lane::load_corpus;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::store::RedbStore;
use chrono::{DateTime, Utc};

/// register C62: the doubled-store size. Anything smaller is refused rather
/// than silently measured (matches `deploy/no-loss-gate.sh`'s own guard).
const MIN_REDB_SIZE: u64 = 17_379_328;
const K: usize = 10;
const TERMS_PER_QUERY: usize = 2;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let source = match args.next() {
        Some(s) => PathBuf::from(s),
        None => {
            eprintln!("usage: evict_probe <source_data_dir> [--grace-days G]");
            std::process::exit(2);
        }
    };
    let mut grace_days: f64 = 0.0;
    while let Some(arg) = args.next() {
        if arg == "--grace-days" {
            let v = args.next().expect("--grace-days requires a value");
            grace_days = v.parse().expect("--grace-days must be a number");
        } else {
            eprintln!("unrecognized argument: {arg}");
            std::process::exit(2);
        }
    }

    // Step 1: validate the source WITHOUT opening it (C73).
    let redb_path = source.join("agent-memory.redb");
    let size = std::fs::metadata(&redb_path).map(|m| m.len()).unwrap_or(0);
    if size < MIN_REDB_SIZE {
        eprintln!(
            "ERROR: {} is {size} bytes, below the minimum {MIN_REDB_SIZE} (register C62) \
             — refusing to probe what looks like a stale/wrong store",
            redb_path.display()
        );
        std::process::exit(2);
    }
    let fulltext_src = source.join("fulltext");
    if !fulltext_src.is_dir() {
        eprintln!(
            "ERROR: {} missing — copying the .redb alone gives an empty keyword index \
             and an invalid reading",
            fulltext_src.display()
        );
        std::process::exit(2);
    }

    // Step 2: four independent scratch copies.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("_tmp")
        .join("examples")
        .join(format!("evict_probe-{}", uuid::Uuid::new_v4()));
    let s1 = root.join("S1");
    let s2 = root.join("S2");
    let s3 = root.join("S3");
    let s4 = root.join("S4");
    for (name, dir) in [("S1", &s1), ("S2", &s2), ("S3", &s3), ("S4", &s4)] {
        copy_store(&source, dir)?;
        println!("scratch\t{name}\t{}", dir.display());
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()?;
    rt.block_on(run(s1, s2, s3, s4, grace_days))
}

// The helper functions live in a separate file (450-line rule); `include!` keeps them in THIS
// module's scope, so nothing about visibility or paths changes.
include!("evict_probe/helpers.rs");
