//! SENSITIVITY SWEEP for the C48 gate.
//!
//! A single run at the register's prescribed settings (2 seed terms, hop 1,
//! expansion limit 10) gave a 1.6% recovery rate. Before concluding "do not ship
//! the lane", rule out that the settings were simply unkind: sweep the plausible
//! parameter space and report the BEST case. If no setting beats raw BM25
//! decisively, the negative result is about the mechanism, not the tuning.
//!
//! Usage: `c48_sweep <data_dir>`

use agent_memory_core::graph_lane::{index_corpus, leave_one_out_recovery, load_corpus};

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

    println!(
        "{:>6} {:>4} {:>5} {:>7} {:>9} {:>9} {:>10}",
        "seeds", "hop", "limit", "misses", "recovered", "rate", "circular%"
    );
    let mut best: Option<(f64, String)> = None;

    for seeds in [2usize, 3, 4] {
        for hop in [1usize, 2] {
            for limit in [10usize, 30] {
                let t0 = std::time::Instant::now();
                let rep = leave_one_out_recovery(&items, &index, seeds, hop, limit, 10);
                let rate = rep.recovery_rate().unwrap_or(0.0);
                println!(
                    "{:>6} {:>4} {:>5} {:>7} {:>9} {:>8.1}% {:>9.1}%   ({:.0}s)",
                    seeds,
                    hop,
                    limit,
                    rep.raw_bm25_miss,
                    rep.recovered,
                    100.0 * rate,
                    100.0 * rep.circular_expansion_rate(),
                    t0.elapsed().as_secs_f64()
                );
                let label = format!("seeds={seeds} hop={hop} limit={limit}");
                if best.as_ref().map(|(b, _)| rate > *b).unwrap_or(true) {
                    best = Some((rate, label));
                }
            }
        }
    }

    match best {
        Some((rate, label)) => println!(
            "\nBEST CASE over the sweep: {:.1}% ({label})\n\
             The decision rule: \"If the lane does not beat raw BM25 decisively, do not ship the lane.\"",
            100.0 * rate
        ),
        None => println!("\nno configuration evaluated"),
    }

    let _ = std::fs::remove_dir_all(&idx_dir);
}
