//! spec-06 R14: the usage-driven-retention evidence probe.
//!
//! Usage: `cargo run --release -p agent-memory-core --example usage_retention_probe \
//!            -- <data_dir_copy> [--inject N] [--seed S]`
//!
//! Point it at a COPY of the store, never the live one: redb is single-writer,
//! so opening the production data dir would fail or contend with the service
//! (see `docs/ops/KNOWLEDGE-PRESERVATION.md`).
//!
//! `load_corpus` → `AgentMemory` over the copy (`concept_graph_enabled: false`,
//! `MockEmbedder`) → `no_loss_probe(&items, 10, 3, |q, k| retrieve_semantic(...))`.
//!
//! `--inject N` writes `read=5, last_read=now` USAGE rows for a deterministic
//! (seeded) sample of N items, ON THE COPY ONLY, before the probe runs — this
//! is what exercises the change (E2); with no `--inject`, USAGE is whatever the
//! copy already had (E1: expected ~empty, so before/after must be identical —
//! see spec-06 R13).

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::eval::no_loss_probe;
use agent_memory_core::graph_lane::load_corpus;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::store::RedbStore;
use agent_memory_core::types::UsageRecord;
use chrono::Utc;
use rand::SeedableRng;
use rand::seq::SliceRandom;

const K: usize = 10;
const TERMS_PER_QUERY: usize = 3;
const EMBEDDING_DIM: usize = 8;

fn main() {
    let mut args = std::env::args().skip(1);
    let data_dir = args
        .next()
        .map(std::path::PathBuf::from)
        .expect("usage: usage_retention_probe <data_dir_copy> [--inject N] [--seed S]");

    let mut inject: Option<usize> = None;
    let mut seed: u64 = 42;
    let rest: Vec<String> = args.collect();
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--inject" => {
                inject = Some(rest[i + 1].parse().expect("--inject N"));
                i += 2;
            }
            "--seed" => {
                seed = rest[i + 1].parse().expect("--seed S");
                i += 2;
            }
            other => panic!("unrecognized argument: {other}"),
        }
    }

    println!(
        "config: embedder=MockEmbedder(dim={EMBEDDING_DIM}) k={K} terms_per_query={TERMS_PER_QUERY}"
    );
    println!("data_dir: {}", data_dir.display());

    // 1. Load the corpus (read-only, per graph_lane::load_corpus's contract).
    let items = load_corpus(&data_dir);
    println!("item count: {}", items.len());

    // 2. Optional injection: write USAGE rows for a deterministic sample,
    // directly on the copy, BEFORE AgentMemory (and its background commit
    // task) ever opens it.
    if let Some(n) = inject {
        let store = RedbStore::open(&data_dir).expect("open store copy for injection");
        let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
        let mut keys: Vec<String> = items.iter().map(|i| i.key.clone()).collect();
        keys.sort();
        keys.shuffle(&mut rng);
        keys.truncate(n.min(keys.len()));
        let now = Utc::now().timestamp();
        let batch: Vec<(String, UsageRecord)> = keys
            .iter()
            .map(|k| {
                (
                    k.clone(),
                    UsageRecord {
                        surfaced: 0,
                        read: 5,
                        last_surfaced: None,
                        last_read: Some(now),
                        day_bucket: 0,
                        day_increments: 0,
                    },
                )
            })
            .collect();
        println!("injecting {} usage rows (seed={seed})", batch.len());
        for k in &keys {
            println!("INJECTED\t{k}");
        }
        store
            .write_usage_batch(&batch)
            .expect("write injected usage");
    }

    // 3. USAGE row count over the corpus (after any injection).
    {
        let store = RedbStore::open(&data_dir).expect("open store copy for usage count");
        let all_keys: Vec<String> = items.iter().map(|i| i.key.clone()).collect();
        let usage_batch = store.read_usage_batch(&all_keys).expect("read_usage_batch");
        let usage_rows = usage_batch.iter().filter(|u| u.is_some()).count();
        println!("USAGE row count: {usage_rows}");
    }

    // 4. Build AgentMemory over the copy: MockEmbedder, concept graph OFF
    // (spec-06's probe does not need graph-expanded retrieval, and disabling
    // it keeps startup fast on a real-sized corpus).
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio runtime");

    let config = MemoryConfig {
        data_dir: data_dir.clone(),
        embedding_dim: EMBEDDING_DIM,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: false,
    };
    let mem = rt.block_on(async {
        AgentMemory::new(config, Box::new(MockEmbedder::new(EMBEDDING_DIM)))
            .await
            .expect("open AgentMemory over the copy")
    });

    // 5. Run the no-loss probe with the REAL retrieve_semantic as the
    // retriever — this is what exercises the wired decay_inputs path.
    //
    // A minority of real corpus terms (e.g. a conflict-hold item's
    // `pair:<key>` tag, surfaced as a probe term) contain a `:` that
    // tantivy's default query parser reads as a field qualifier
    // (`FieldDoesNotExist`), since the fulltext schema has no such field. A
    // parse failure is corpus data, not a crash: treat it as "no results" —
    // the item then legitimately counts as unreachable-by-that-query, which
    // is what it is, rather than aborting the whole probe run.
    let query_errors = std::cell::Cell::new(0usize);
    let report = no_loss_probe(&items, K, TERMS_PER_QUERY, |q, k| {
        rt.block_on(async { mem.retrieve_semantic(None, q, k).await })
            .unwrap_or_else(|e| {
                query_errors.set(query_errors.get() + 1);
                eprintln!("query failed, treated as no results: {q:?}: {e}");
                Vec::new()
            })
            .into_iter()
            .map(|(item, _score)| item.key)
            .collect::<Vec<_>>()
    });
    println!(
        "query_errors (treated as no results): {}",
        query_errors.get()
    );

    println!("hit: {}", report.hit);
    println!("sibling: {}", report.sibling);
    println!("unreachable: {}", report.unreachable);
    println!("skipped: {}", report.skipped);
    println!("unreachable_rate: {:.4}", report.unreachable_rate());
    println!("mean_hit_rank: {:.4}", report.mean_hit_rank);

    println!("\n-- UNREACHABLE (key, query) --");
    for r in report.results.iter().filter(|r| {
        matches!(
            r.outcome,
            agent_memory_core::eval::ProbeOutcome::Unreachable
        )
    }) {
        println!("  {}\n     query={:?}", r.key, r.query);
    }

    // Full per-item classification, machine-diffable across two runs (E2's
    // "un-injected items' classification unchanged item-for-item" needs
    // exactly this, not just the unreachable list).
    println!("\n-- FULL CLASSIFICATION (key\\toutcome) --");
    for r in &report.results {
        let outcome = match r.outcome {
            agent_memory_core::eval::ProbeOutcome::Hit(rank) => format!("Hit({rank})"),
            agent_memory_core::eval::ProbeOutcome::Sibling => "Sibling".to_string(),
            agent_memory_core::eval::ProbeOutcome::Unreachable => "Unreachable".to_string(),
        };
        println!("{}\t{}", r.key, outcome);
    }
}
