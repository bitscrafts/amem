//! spec-10: run opus's fixed protocol and report the diagnostics it demands.
//!
//! Reports, in opus's order:
//!   * the PAIRED raw-vs-null rates over ONE population (fixes 1+2),
//!   * the ANCHOR-IN-EXPANSION share (fix 3) — the number that says whether the
//!     rate measures a vocabulary bridge or the seed-selection rule,
//!   * the SIBLING-seeded population and its raw-vs-null (fix 4),
//!   * the FUSED harm arm: gained/lost at top-10 (fix 5),
//!   * the round-trip fidelity check (fix 7).
//!
//! Usage: `graph_paired <data_dir> [--exact]`
//!   default: Incremental sweep (fast, known to drift)
//!   --exact: ExactRebuild per item (cannot drift; much slower)

use agent_memory_core::graph_lane::{index_corpus, load_corpus};
use agent_memory_core::graph_lane_paired::{
    HarmReport, SweepMode, family_recall, fused_harm_arm, masked_seed_recovery_paired,
    sibling_seed, sibling_seed_recovery,
};

fn main() {
    // Collect the flags ONCE. `Iterator::any` CONSUMES the iterator, so
    // `args.any(..--exact) ; args.any(..--harm)` left the second call reading an
    // exhausted iterator and it always returned false -- measured: `--harm` was
    // passed and the run still printed "SKIPPED". This is why the flag is read
    // from a Vec and never from a live iterator.
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let dir = argv
        .first()
        .cloned()
        .expect("usage: graph_paired <data_dir> [--exact] [--harm] [--family]");
    let exact = argv.iter().any(|a| a == "--exact");
    let want_harm = argv.iter().any(|a| a == "--harm");
    let want_family = argv.iter().any(|a| a == "--family");

    let items = load_corpus(&std::path::PathBuf::from(&dir));
    let n = items.len();
    println!("corpus: {n} items");
    println!(
        "sweep mode: {}",
        if exact {
            "ExactRebuild (fresh graph per item -- cannot drift)"
        } else {
            "Incremental (fast, round trip known to drift -- see graph_roundtrip)"
        }
    );

    let idx_dir = std::env::temp_dir().join(format!("amem-paired-idx-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&idx_dir);
    std::fs::create_dir_all(&idx_dir).unwrap();
    let index = index_corpus(&items, &idx_dir);

    let mode = if exact {
        SweepMode::ExactRebuild
    } else {
        SweepMode::Incremental
    };

    // ---- fixes 1-3: the paired protocol ---------------------------------------
    let rep = masked_seed_recovery_paired(&items, &index, 1, 10, 10, mode);
    println!("\n=== PAIRED masked-seed protocol (fixes 1-3) ===");
    println!(
        "  paired population (measured in BOTH arms) : {}",
        rep.total
    );
    println!(
        "  skipped (no seed or no null candidate)    : {}",
        rep.skipped
    );
    println!(
        "  raw BM25 hit on the seed alone            : {}",
        rep.raw_bm25_hit
    );
    println!(
        "  raw BM25 MISS (= the paired denominator)  : {}",
        rep.raw_bm25_miss
    );
    println!(
        "  RAW  arm recovered                        : {}",
        rep.raw_recovered
    );
    println!(
        "  NULL arm recovered (same items!)          : {}",
        rep.null_recovered
    );
    match (rep.raw_rate(), rep.null_rate()) {
        (Some(r), Some(u)) => {
            println!(
                "  RAW  rate                                 : {:.2}%",
                100.0 * r
            );
            println!(
                "  NULL rate                                 : {:.2}%",
                100.0 * u
            );
            println!(
                "  difference                                : {:.2} points",
                100.0 * (r - u)
            );
        }
        _ => println!("  rates: UNDEFINED (no misses)"),
    }
    let (raw_only, null_only) = rep.discordant();
    println!("  McNemar discordant pairs raw-only={raw_only} null-only={null_only}");
    println!();
    println!("  fix 3 -- ANCHOR-IN-EXPANSION:");
    println!(
        "    raw-arm hits                            : {}",
        rep.raw_arm_hits
    );
    println!(
        "    of those, anchor was in the expansion   : {}",
        rep.anchor_in_expansion
    );
    println!();
    println!("  THE DECISIVE ARM -- anchor (the item's OWN concept) REMOVED:");
    println!(
        "    population                               : {}",
        rep.anchor_excluded_population
    );
    println!(
        "    recovered                                : {}",
        rep.anchor_excluded_recovered
    );
    match rep.anchor_excluded_rate() {
        Some(r) => println!(
            "    rate                                     : {:.2}%   <- compare with NULL {:.2}%; if no better, there is NO bridge",
            100.0 * r,
            rep.null_rate().map(|n| 100.0 * n).unwrap_or(0.0)
        ),
        None => println!("    rate: UNDEFINED"),
    }
    println!();
    match rep.anchor_in_expansion_share() {
        Some(s) => println!(
            "    share                                   : {:.1}%   <- near 100% means the rate measures SEED SELECTION, not bridging",
            100.0 * s
        ),
        None => println!("    share: UNDEFINED (no raw-arm hits)"),
    }

    // ---- fix 4: sibling-seeded population ------------------------------------
    let content_df = {
        let mut m = std::collections::HashMap::new();
        for it in &items {
            for c in agent_memory_core::graph::extract_concepts(&it.content, &it.metadata.tags) {
                *m.entry(c).or_insert(0u32) += 1;
            }
        }
        m
    };
    let hi = ((n as f64 * 0.05).floor() as u32).max(2);
    let mut sib_pop = 0usize;
    for it in &items {
        if sibling_seed(it, &items, &content_df, hi).is_some() {
            sib_pop += 1;
        }
    }
    println!("\n=== fix 4. SIBLING-seeded protocol (relevance from OUTSIDE the graph) ===");
    println!(
        "  items with an eligible sibling seed : {sib_pop} of {n} ({:.1}%)",
        100.0 * sib_pop as f64 / n as f64
    );
    println!("  (seed band: 2 <= df <= {hi}; activity families excluded; NO adjacency required)");
    let sib = sibling_seed_recovery(&items, &index, 1, 10, 10, hi);
    println!();
    println!("  --- the HONEST test: relevance defined OUTSIDE the graph ---");
    println!("    paired population          : {}", sib.total);
    println!("    skipped                    : {}", sib.skipped);
    println!(
        "    raw BM25 HITS (sibling seed): {}  ({:.2}%)",
        sib.raw_hits,
        100.0 * sib.raw_rate().unwrap_or(0.0)
    );
    println!(
        "    RAW MISS                   : {}",
        sib.total - sib.raw_hits
    );
    println!("    GRAPH recovered on misses  : {}", sib.graph_recovered);
    println!("    NULL  recovered on misses  : {}", sib.null_recovered);
    match (sib.graph_rate(), sib.null_rate()) {
        (Some(g), Some(u)) => {
            println!("    GRAPH rate                 : {:.2}%", 100.0 * g);
            println!("    NULL  rate                 : {:.2}%", 100.0 * u);
            println!(
                "    difference                 : {:.2} points",
                100.0 * (g - u)
            );
        }
        _ => println!("    rates: UNDEFINED"),
    }

    // ---- fix 5: the fused harm arm (OPT-IN: O(n^2), ~40 min on 1187 items) ---
    let harm = if want_harm {
        fused_harm_arm(&items, &index, 1, 10, 10, hi, mode)
    } else {
        println!(
            "\n=== fix 5. FUSED harm arm: SKIPPED (pass --harm; O(n^2) full rebuild per item) ==="
        );
        HarmReport::default()
    };
    println!("\n=== fix 5. FUSED harm arm (what G2 needs) ===");
    println!("  population (unmasked seeds, df >= 2) : {}", harm.total);
    println!("  raw hits                             : {}", harm.raw_hits);
    println!("  GAINED (fused found, raw did not)    : {}", harm.gained);
    println!("  LOST   (raw found, fused did not)    : {}", harm.lost);
    match harm.gain_loss_ratio() {
        Some(r) => println!(
            "  gain/loss ratio                      : {:.2}   (G2 wants >= 2)",
            r
        ),
        None => println!(
            "  gain/loss ratio                      : UNDEFINED -- nothing lost (best case)"
        ),
    }

    // ---- stage 7: the THEMATIC (family) recall gate (spec-11) ------------------
    if want_family {
        for k in [20usize, 10] {
            let fam = family_recall(&items, &index, k, 1, 10, hi, mode);
            println!();
            println!(
                "=== stage 7. FAMILY recall gate at k={k} (relevance from key_family, NOT the graph) ==="
            );
            println!("  population (eligible items)  : {}", fam.total);
            println!("  skipped (ineligible)         : {}", fam.skipped);
            println!("  families contributing        : {}", fam.families);
            println!(
                "  restore failures             : {}  (must be 0)",
                fam.restore_failures
            );
            println!(
                "  raw  recall (seed alone)     : {}  {}",
                fam.raw_recall_at_k,
                fam.raw_rate()
                    .map(|r| format!("({:.2}%)", 100.0 * r))
                    .unwrap_or("(UNDEFINED)".into())
            );
            println!(
                "  lane recall (seed+expansion) : {}  {}",
                fam.lane_recall_at_k,
                fam.lane_rate()
                    .map(|r| format!("({:.2}%)", 100.0 * r))
                    .unwrap_or("(UNDEFINED)".into())
            );
            println!(
                "  null recall (seed+matched)   : {}  {}",
                fam.null_recall_at_k,
                fam.null_rate()
                    .map(|r| format!("({:.2}%)", 100.0 * r))
                    .unwrap_or("(UNDEFINED)".into())
            );
            match fam.margin_over_null() {
                Some(m) => {
                    println!("  MARGIN over NULL             : {m:.2} points   (gate: >= 10.0)")
                }
                None => println!("  MARGIN over NULL             : UNDEFINED (empty population)"),
            }
            match fam.passes_gate() {
                Some(true) => println!("  VERDICT: PASS"),
                Some(false) => println!("  VERDICT: FAIL"),
                None => println!("  VERDICT: UNDEFINED -- no population to measure"),
            }
        }
    } else {
        println!("\n=== stage 7. FAMILY recall gate: SKIPPED (pass --family) ===");
    }

    let _ = std::fs::remove_dir_all(&idx_dir);
}
