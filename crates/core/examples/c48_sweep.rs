//! SENSITIVITY SWEEP for the C48 gate, over BOTH seed modes.
//!
//! A single run at the register's prescribed settings (2 seed terms, hop 1,
//! expansion limit 10) gave a 1.6% recovery rate — but under
//! [`SeedMode::KeySegments`], whose vocabulary is key segments, only **21%** of
//! which are even graph nodes. That run may have measured **broken seeding**
//! rather than the lane.
//!
//! So this sweeps both seed modes and the plausible parameter space, and reports
//! the BEST case for each. If no setting under either mode beats raw BM25
//! decisively, the negative result is about the mechanism, not the tuning or the
//! seeding.
//!
//! Usage: `c48_sweep <data_dir>`

use agent_memory_core::graph_lane::{
    SeedMode, index_corpus, leave_one_out_recovery_seeded, load_corpus,
};

fn main() {
    let dir = std::env::args()
        .nth(1)
        .expect("usage: c48_sweep <data_dir>");
    let data_dir = std::path::PathBuf::from(&dir);

    let items = load_corpus(&data_dir);
    println!("corpus: {} items\n", items.len());

    let idx_dir = std::env::temp_dir().join(format!("amem-c48s-idx-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&idx_dir);
    std::fs::create_dir_all(&idx_dir).unwrap();
    let index = index_corpus(&items, &idx_dir);

    for mode in [SeedMode::KeySegments, SeedMode::ContentConcepts] {
        println!("=== seed mode: {mode:?} ===");
        println!(
            "{:>6} {:>4} {:>5} {:>8} {:>10} {:>8} {:>10}",
            "seeds", "hop", "limit", "misses", "recovered", "rate", "circular%"
        );
        let mut best: Option<(f64, String)> = None;

        for seeds in [2usize, 3, 4] {
            for hop in [1usize, 2] {
                for limit in [10usize, 30] {
                    let rep =
                        leave_one_out_recovery_seeded(&items, &index, seeds, hop, limit, 10, mode);
                    let rate = rep.recovery_rate().unwrap_or(0.0);
                    println!(
                        "{:>6} {:>4} {:>5} {:>8} {:>10} {:>7.1}% {:>9.1}%",
                        seeds,
                        hop,
                        limit,
                        rep.raw_bm25_miss,
                        rep.recovered,
                        100.0 * rate,
                        100.0 * rep.circular_expansion_rate()
                    );
                    let label = format!("{mode:?} seeds={seeds} hop={hop} limit={limit}");
                    if best.as_ref().map(|(b, _)| rate > *b).unwrap_or(true) {
                        best = Some((rate, label));
                    }
                }
            }
        }
        if let Some((rate, label)) = best {
            println!("  best for {mode:?}: {:.1}%  ({label})\n", 100.0 * rate);
        }
    }

    println!(
        "The decision rule: \"If the lane does not beat raw BM25 decisively, do \
         not ship the lane.\""
    );

    let _ = std::fs::remove_dir_all(&idx_dir);
}
