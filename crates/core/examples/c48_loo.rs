//! Run the C48 gate against a real store COPY.
//!
//! Usage: `cargo run --release -p agent-memory-core --example c48_loo -- <data_dir>`
//!
//! Point it at a COPY of the store, never the live one: redb is single-writer,
//! so opening the production data dir would fail or contend with the service.
//!
//! Prints the decisive number — the recovery rate over raw-BM25 misses — and the
//! circularity check that says how much of any gain came from the item's own
//! vocabulary.

use agent_memory_core::graph_lane::{
    DEFAULT_EXPANSION_LIMIT, DEFAULT_LANE_K, DEFAULT_SEED_TERMS, index_corpus,
    leave_one_out_recovery, load_corpus, summarize,
};

fn main() {
    let dir = std::env::args().nth(1).expect("usage: c48_loo <data_dir>");
    let data_dir = std::path::PathBuf::from(&dir);

    let items = load_corpus(&data_dir);
    println!("loaded {} items from {}", items.len(), data_dir.display());

    // Build the index ONCE over the whole corpus: it does not change per item.
    let idx_dir = std::env::temp_dir().join(format!("amem-c48-idx-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&idx_dir);
    std::fs::create_dir_all(&idx_dir).unwrap();
    let index = index_corpus(&items, &idx_dir);

    let t0 = std::time::Instant::now();
    let rep = leave_one_out_recovery(
        &items,
        &index,
        DEFAULT_SEED_TERMS,
        1,
        DEFAULT_EXPANSION_LIMIT,
        DEFAULT_LANE_K,
    );
    let elapsed = t0.elapsed();

    println!("{}", summarize(&rep));
    println!("  elapsed        : {:.1}s", elapsed.as_secs_f64());

    // The most informative cases: recovered misses and unrecovered misses, so a
    // human can see whether the lane is finding things for the right reason.
    let mut recovered: Vec<_> = rep
        .results
        .iter()
        .filter(|r| !r.raw_bm25_hit && r.graph_lane_hit)
        .collect();
    let mut missed: Vec<_> = rep
        .results
        .iter()
        .filter(|r| !r.raw_bm25_hit && !r.graph_lane_hit)
        .collect();
    recovered.truncate(12);
    missed.truncate(12);

    println!("\n-- RECOVERED (raw BM25 missed, expansion lane found) --");
    for r in &recovered {
        println!(
            "  {}\n     seed={:?}\n     expansion={:?} ({} circular)",
            r.key, r.seed_terms, r.expansion_terms, r.circular_terms
        );
    }
    println!("\n-- STILL MISSED (neither condition found it) --");
    for r in &missed {
        println!(
            "  {}\n     seed={:?}\n     expansion={:?}",
            r.key, r.seed_terms, r.expansion_terms
        );
    }

    let _ = std::fs::remove_dir_all(&idx_dir);
}
