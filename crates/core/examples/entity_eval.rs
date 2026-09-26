//! The entity-graph eval: does the graph say something the ITEMS do not?
//!
//! ## The question this answers
//!
//! The lexical lane failed on a retrieval metric (G2: 29 gained / 286 lost) that
//! asked "does the lane improve RANK". That metric is the wrong instrument for
//! this artifact: the entity reader does not participate in ranking at all, by
//! design, so a rank metric can only ever report "no change" or, if misapplied,
//! manufacture a loss.
//!
//! What the reader claims is narrower and testable: **it connects items that
//! retrieval would treat as separate.** A relation `X -> Y` is only additive if
//! there is an item mentioning X but NOT Y, and an item mentioning Y but NOT X:
//! then someone holding only the X-side item learns about Y from the graph, and
//! could not have reached it otherwise.
//!
//! ## A VACUOUS DEFINITION, CAUGHT BEFORE IT WAS REPORTED
//!
//! The first version of this metric defined "cross-item" as *the two endpoints'
//! evidence sets have EMPTY intersection*. That is **impossible by construction**:
//! a relation is extracted from an item that mentions both endpoints, so that
//! item is always in both sets and the intersection is never empty. It reported
//! `0 of 7858` — a number that looks like a finding and is actually a broken
//! instrument, the same defect class as a counter that can never fire.
//!
//! The correct definition: an edge is cross-item when **each endpoint has
//! evidence beyond the items they share** — `src.items \ tgt.items` AND
//! `tgt.items \ src.items` are both non-empty. `shared_evidence` is reported
//! alongside so the distinction is visible rather than asserted.
//!
//! ## The pre-registered gate
//!
//! Written down BEFORE the run, so it cannot be adjusted to fit the answer:
//!
//!   **G4: of the relations the reader RETURNS, at least 25% must be cross-item**
//!   (each endpoint's evidence reaching beyond the items they share) — otherwise
//!   the graph is largely a reformatting of the corpus and adds nothing worth
//!   its storage.
//!
//! A high cross-item share is a NECESSARY condition for the graph to be worth
//! wiring in, not a sufficient one: it says the graph holds new information, not
//! that adding it to an answer improves the answer. That is the graded-answer
//! test, which needs a real query set and a judge.
//!
//! Usage:
//!   entity_eval <data_dir> [samples]

use std::collections::HashSet;

use agent_memory_core::entity_graph::{EntityRecord, RelationRecord, normalise};
use agent_memory_core::entity_reader::{
    ReaderConfig, context_for_query, degree_histogram, neighbours,
};
use agent_memory_core::store::RedbStore;

/// The pre-registered bar. Fixed before the run.
const G4_CROSS_ITEM_MIN_SHARE: f64 = 0.25;

/// An edge is cross-item when each endpoint's evidence reaches beyond the items
/// they share. Returns (is_cross, shared_count).
///
/// `shared == 0` is impossible for an extracted relation (the extracting item
/// mentions both), so it is reported as a data bug rather than as a result.
fn classify(src_items: &[String], tgt_items: &[String]) -> (bool, usize) {
    let s: HashSet<&str> = src_items.iter().map(String::as_str).collect();
    let t: HashSet<&str> = tgt_items.iter().map(String::as_str).collect();
    let shared = s.intersection(&t).count();
    let src_only = s.difference(&t).count();
    let tgt_only = t.difference(&s).count();
    (src_only > 0 && tgt_only > 0, shared)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = args
        .first()
        .cloned()
        .unwrap_or_else(|| "/projects/_tmp/c48-corpus".into());
    let samples: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(300);

    println!("=============== ENTITY GRAPH EVAL ===============");
    println!("  store   : {dir}");
    println!(
        "  gate    : G4 = >= {:.0}% of RETURNED relations must be cross-item",
        100.0 * G4_CROSS_ITEM_MIN_SHARE
    );

    let store = match RedbStore::open(std::path::Path::new(&dir)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("FATAL: cannot open store: {e}");
            std::process::exit(2);
        }
    };
    let (entities, relations) = match store.dump_entity_graph() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("FATAL: cannot read graph: {e}");
            std::process::exit(2);
        }
    };
    if entities.is_empty() {
        eprintln!("graph is empty -- run entity_load first");
        std::process::exit(3);
    }
    println!(
        "\n  graph   : {} entities, {} relations",
        entities.len(),
        relations.len()
    );

    // ---- 1. within-item vs cross-item -------------------------------------
    let by_key: std::collections::HashMap<String, &EntityRecord> =
        entities.iter().map(|e| (normalise(&e.name), e)).collect();

    let mut within = 0usize;
    let mut cross = 0usize;
    let mut unknown_endpoint = 0usize;
    let mut impossible_shared_zero = 0usize;
    let mut cross_edges: Vec<(&RelationRecord, &EntityRecord, &EntityRecord)> = Vec::new();

    for r in &relations {
        let (Some(src), Some(tgt)) = (by_key.get(&r.source), by_key.get(&r.target)) else {
            unknown_endpoint += 1;
            continue;
        };
        let (is_cross, shared) = classify(&src.items, &tgt.items);
        if shared == 0 {
            impossible_shared_zero += 1;
        }
        if is_cross {
            cross += 1;
            cross_edges.push((r, src, tgt));
        } else {
            within += 1;
        }
    }
    let total_known = within + cross;
    println!("\n  --- 1. is the graph connecting items that retrieval keeps apart? ---");
    println!("    cross-item edges (each endpoint has evidence BEYOND the shared items) : {cross}");
    println!(
        "    within-item edges (both endpoints live in the same items)             : {within}"
    );
    println!(
        "    endpoints absent from the entity table                                : {unknown_endpoint}"
    );
    if impossible_shared_zero > 0 {
        println!(
            "    !! {impossible_shared_zero} edges had ZERO shared items -- impossible for an\n\
             \x20      extracted relation; treat as a data bug, not a finding"
        );
    }
    if total_known > 0 {
        println!(
            "    cross-item share of all edges: {:.1}%",
            100.0 * cross as f64 / total_known as f64
        );
    }

    // ---- 2. can the reader DELIVER a cross-item edge? ----------------------
    let cfg = ReaderConfig::default();
    let sample_n = samples.min(cross_edges.len());
    let mut delivered = 0usize;
    let mut both_parties = 0usize;
    let mut returned_edges_total = 0usize;
    let mut returned_edges_cross = 0usize;
    let mut walkable = 0usize;

    println!("\n  --- 2. does the reader SURFACE it? (sample of {sample_n}) ---");
    for (rel, src, tgt) in cross_edges.iter().take(sample_n) {
        let query = format!("{} {}", src.name, tgt.name);
        let ctx = context_for_query(&query, &entities, &relations, cfg);

        let hit = ctx.relations.iter().any(|r| {
            r.source == rel.source && r.target == rel.target && r.description == rel.description
        });
        if hit {
            delivered += 1;
        }
        let shown: HashSet<String> = ctx
            .entities
            .iter()
            .map(|c| normalise(&c.entity.name))
            .collect();
        if shown.contains(&rel.source) && shown.contains(&rel.target) {
            both_parties += 1;
        }

        // The gate's numerator: of the relations the reader ACTUALLY returned
        // for these queries, how many are cross-item?
        for r in &ctx.relations {
            returned_edges_total += 1;
            if let (Some(s), Some(t)) = (by_key.get(&r.source), by_key.get(&r.target)) {
                let (is_cross, _) = classify(&s.items, &t.items);
                if is_cross {
                    returned_edges_cross += 1;
                }
            }
        }

        // Walkability: is the target reachable in one hop from the source?
        let n = neighbours(&src.name, &relations, 200);
        let tk = normalise(&tgt.name);
        if n.iter().any(|r| r.source == tk || r.target == tk) {
            walkable += 1;
        }
    }
    if sample_n > 0 {
        println!(
            "    exact edge returned    : {delivered}/{sample_n} ({:.1}%)",
            100.0 * delivered as f64 / sample_n as f64
        );
        println!(
            "    both endpoints shown   : {both_parties}/{sample_n} ({:.1}%)",
            100.0 * both_parties as f64 / sample_n as f64
        );
        println!(
            "    target reachable 1 hop : {walkable}/{sample_n} ({:.1}%)",
            100.0 * walkable as f64 / sample_n as f64
        );
    }

    // ---- the gate ----------------------------------------------------------
    let share = if returned_edges_total > 0 {
        returned_edges_cross as f64 / returned_edges_total as f64
    } else {
        0.0
    };
    println!("\n  === G4: cross-item share of RETURNED relations ===");
    println!("    returned relations    : {returned_edges_total}");
    println!("    of which cross-item   : {returned_edges_cross}");
    println!("    share                 : {:.1}%", 100.0 * share);
    println!(
        "    bar                   : >= {:.0}%",
        100.0 * G4_CROSS_ITEM_MIN_SHARE
    );
    println!(
        "    VERDICT               : {}",
        if returned_edges_total == 0 {
            "INCONCLUSIVE -- the reader returned no relations to judge"
        } else if share >= G4_CROSS_ITEM_MIN_SHARE {
            "PASS -- the returned context carries information retrieval alone lacks"
        } else {
            "FAIL -- the returned context is largely a reformatting of the corpus"
        }
    );

    // ---- graph shape -------------------------------------------------------
    let hist = degree_histogram(&entities);
    let mut h: Vec<_> = hist.into_iter().collect();
    h.sort_by_key(|(d, _)| *d);
    let d0 = h
        .iter()
        .find(|(d, _)| *d == 0)
        .map(|(_, n)| *n)
        .unwrap_or(0);
    let d1 = h
        .iter()
        .find(|(d, _)| *d == 1)
        .map(|(_, n)| *n)
        .unwrap_or(0);
    println!("\n  --- graph shape ---");
    println!(
        "    degree 0 (isolated): {d0}  ({:.1}%)",
        pct(d0, entities.len())
    );
    println!(
        "    degree 1 (leaf)    : {d1}  ({:.1}%)",
        pct(d1, entities.len())
    );
    println!("    (a graph where nearly everything has degree <=1 is a list)");

    println!("\n  --- WHAT THIS DOES NOT PROVE ---");
    println!("    A high cross-item share says the graph HOLDS new information.");
    println!("    It does not say that ADDING it to an answer improves the answer.");
    println!("    That is the graded-answer test (with vs without context, judged");
    println!("    blind), which needs a real query set and a judge.");
}

fn pct(n: usize, total: usize) -> f64 {
    if total == 0 {
        0.0
    } else {
        100.0 * n as f64 / total as f64
    }
}
