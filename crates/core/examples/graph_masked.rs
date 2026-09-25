//! spec-09 stage 0 verification: run the NEW masked-seed protocol on the real
//! corpus, in both arms, and report the population it can actually see.
//!
//! Before spec-09 the old protocol gave 98.1% of items ZERO expansion, so every
//! rate it produced was diluted by the harness. This probe answers the only
//! question that matters for stage 0: **can the new harness observe the lane?**
//!
//! Usage: `graph_masked <data_dir>`

use agent_memory_core::graph_lane::{Arm, index_corpus, load_corpus, masked_seed_recovery};

fn main() {
    let dir = std::env::args()
        .nth(1)
        .expect("usage: graph_masked <data_dir>");
    let items = load_corpus(&std::path::PathBuf::from(&dir));
    println!("corpus: {} items\n", items.len());

    let idx_dir = std::env::temp_dir().join(format!("amem-masked-idx-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&idx_dir);
    std::fs::create_dir_all(&idx_dir).unwrap();
    let index = index_corpus(&items, &idx_dir);

    for arm in [Arm::Raw, Arm::Null] {
        let rep = masked_seed_recovery(&items, &index, 1, 10, 10, arm);
        let rate = rep.recovery_rate();
        println!("=== arm {arm:?} ===");
        println!(
            "  population  (items with a masked seed) : {:>5}",
            rep.total
        );
        println!(
            "  skipped     (no eligible associate)    : {:>5}",
            rep.skipped
        );
        println!(
            "  seeds chosen                           : {:>5}",
            rep.seeds_chosen
        );
        println!(
            "  seeds with df==1                       : {:>5}",
            rep.seeds_with_df1
        );
        println!(
            "  items with EMPTY expansion             : {:>5}  ({:.1}%)   <- was 98.1% pre-spec-09",
            rep.items_with_empty_expansion,
            100.0 * rep.items_with_empty_expansion as f64 / rep.total.max(1) as f64
        );
        println!(
            "  raw BM25 hit on the masked seed alone  : {:>5}",
            rep.raw_bm25_hit
        );
        println!(
            "  raw BM25 MISS                          : {:>5}",
            rep.raw_bm25_miss
        );
        println!(
            "  RECOVERED (lane found what raw missed) : {:>5}",
            rep.recovered
        );
        println!(
            "  LOST (raw found, lane alone would not)  : {:>5}",
            rep.lost
        );
        match rate {
            Some(r) => println!(
                "  recovery rate                          : {:.2}%",
                100.0 * r
            ),
            None => println!("  recovery rate                          : UNDEFINED (no misses)"),
        }
        println!(
            "  circular expansion rate                : {:.1}%",
            100.0 * rep.circular_expansion_rate()
        );
        println!();
    }

    let _ = std::fs::remove_dir_all(&idx_dir);
}
