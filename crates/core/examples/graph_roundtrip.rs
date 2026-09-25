//! Is the leave-one-out round trip FAITHFUL over a whole sweep, or does the graph
//! degrade as the sweep proceeds?
//!
//! Motivating measurement: with a STABLE graph (no round trip), the masked-seed
//! protocol picks 272 df=1 anchors on the live corpus. With the round trip
//! performed per item exactly as the shipped loop does, it picks 58. If the
//! round trip were faithful, those numbers would be identical.
//!
//! Suspected mechanism (register F3): `index_item` skips pairs involving a
//! "retired hub", and `is_retired_hub` compares df against
//! `df_cap = max(8, 0.2 * live_items)`. `remove_item` decrements `live_items`
//! BEFORE `index_item` restores it, and the cap is recomputed at each step — so
//! the cap a pair is tested against during the restore need not be the cap it was
//! created under. Over N iterations that can accumulate.
//!
//! Usage: `graph_roundtrip <data_dir>`

use agent_memory_core::graph::{ConceptGraph, extract_concepts};
use agent_memory_core::graph_lane::load_corpus;

fn main() {
    let dir = std::env::args()
        .nth(1)
        .expect("usage: graph_roundtrip <data_dir>");
    let items = load_corpus(&std::path::PathBuf::from(&dir));
    println!("corpus: {} items\n", items.len());

    // Baseline: a fresh graph, never touched.
    let fresh = ConceptGraph::new();
    {
        let all = items
            .iter()
            .map(|i| (i.content.as_str(), i.metadata.tags.as_slice()));
        fresh.rebuild_from_items(all);
    }
    let (fresh_nodes, fresh_edges) = fresh.debug_shape();
    println!(
        "FRESH rebuild            : nodes={} edges={}",
        fresh_nodes.len(),
        fresh_edges.len()
    );

    // The sweep: remove + restore every item, in order, exactly as shipped.
    let swept = ConceptGraph::new();
    {
        let all = items
            .iter()
            .map(|i| (i.content.as_str(), i.metadata.tags.as_slice()));
        swept.rebuild_from_items(all);
    }
    let mut after: Vec<(usize, usize)> = Vec::new();
    for (n, item) in items.iter().enumerate() {
        swept.remove_item(&item.content, &item.metadata.tags);
        let _ = swept.index_item(&item.content, &item.metadata.tags);
        if n == 0 || n + 1 == items.len() || (n + 1) % 250 == 0 {
            after.push((n + 1, swept.edge_count()));
        }
    }
    let (swept_nodes, swept_edges) = swept.debug_shape();
    println!(
        "AFTER the full round trip: nodes={} edges={}",
        swept_nodes.len(),
        swept_edges.len()
    );

    let dn = fresh_nodes.len() as i64 - swept_nodes.len() as i64;
    let de = fresh_edges.len() as i64 - swept_edges.len() as i64;
    println!("\ndelta (fresh - swept)    : nodes={dn:+} edges={de:+}");
    println!("\nedge count as the sweep proceeds:");
    for (n, e) in &after {
        println!("  after {n:>5} items: edges={e}");
    }

    // Which concepts vanished entirely?
    use std::collections::HashSet;
    let fresh_set: HashSet<&String> = fresh_nodes.iter().collect();
    let swept_set: HashSet<&String> = swept_nodes.iter().collect();
    let lost: Vec<&&String> = fresh_set.difference(&swept_set).collect();
    println!(
        "\nconcepts present after a fresh rebuild but GONE after the sweep: {}",
        lost.len()
    );
    let lost_df1 = lost
        .iter()
        .filter(|c| {
            let mut d = 0u32;
            for it in &items {
                if extract_concepts(&it.content, &it.metadata.tags).contains(&***c) {
                    d += 1;
                }
            }
            d == 1
        })
        .count();
    println!("  of those, df==1 in the corpus (singletons the sweep dropped): {lost_df1}");
    for c in lost.iter().take(8) {
        println!("    {} ", c);
    }

    println!();
    if de != 0 || dn != 0 {
        println!("VERDICT: the round trip is NOT faithful over a sweep. The leave-one-out");
        println!("         harness therefore measures a graph that DEGRADES as it runs, and");
        println!("         each arm of the sweep sees a differently-degraded graph (the Null");
        println!("         arm skips the round trip on an item with no candidate, so it drifts");
        println!("         differently from Raw). Both arms' numbers are suspect.");
    } else {
        println!("VERDICT: the round trip is faithful over the full sweep.");
    }
}
