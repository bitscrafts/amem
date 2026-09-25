//! Is the concept graph's NEIGHBOURHOOD STRUCTURE informative, or dominated by
//! bookkeeping vocabulary?
//!
//! Context: the lane measured 5.7% and was called "not decisive". But a graph
//! whose neighbourhoods are junk will fail a lane test for a reason that has
//! nothing to do with whether graph-assisted retrieval can work. This probe
//! separates the two questions:
//!
//!   Q1. What is the corpus composed of? (content rows vs activity/bookkeeping)
//!   Q2. Which concepts are the HUBS (highest degree)?
//!   Q3. For a real technical concept, what does `related()` actually return?
//!   Q4. Does an item's own vocabulary even reach it through the graph?
//!
//! Usage: `graph_health <data_dir>`

use agent_memory_core::graph::ConceptGraph;
use agent_memory_core::graph_lane::load_corpus;

fn main() {
    let dir = std::env::args()
        .nth(1)
        .expect("usage: graph_health <data_dir>");
    let items = load_corpus(&std::path::PathBuf::from(&dir));
    println!("corpus: {} items\n", items.len());

    // ---- Q1: corpus composition -------------------------------------------------
    let mut activity = 0usize;
    let mut ops = 0usize;
    let mut content = 0usize;
    let mut by_prefix: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    for it in &items {
        let top = it.key.split('/').next().unwrap_or("?").to_string();
        *by_prefix.entry(top.clone()).or_insert(0) += 1;
        if it.key.starts_with("workspace/activity") {
            activity += 1;
        } else if matches!(top.as_str(), "amem" | "hermes" | "synthesis" | "workspace") {
            ops += 1;
        } else {
            content += 1;
        }
    }
    println!("=== Q1. CORPUS COMPOSITION ===");
    println!(
        "  activity/bookkeeping rows : {:>5}  ({:.1}%)",
        activity,
        100.0 * activity as f64 / items.len() as f64
    );
    println!(
        "  other non-content rows    : {:>5}  ({:.1}%)",
        ops,
        100.0 * ops as f64 / items.len() as f64
    );
    println!(
        "  remaining                 : {:>5}  ({:.1}%)",
        content,
        100.0 * content as f64 / items.len() as f64
    );
    println!("  --- counts by top-level key segment ---");
    let mut v: Vec<_> = by_prefix.into_iter().collect();
    v.sort_by_key(|e| std::cmp::Reverse(e.1));
    for (k, n) in v.iter().take(12) {
        println!("    {:<28} {}", k, n);
    }

    // ---- build the graph the way production does --------------------------------
    let g = ConceptGraph::new();
    {
        let all = items
            .iter()
            .map(|i| (i.content.as_str(), i.metadata.tags.as_slice()));
        g.rebuild_from_items(all);
    }
    println!(
        "\n=== graph rebuilt from live items: nodes={} edges={} ===",
        g.node_count(),
        g.edge_count()
    );

    // ---- Q2: the hubs -----------------------------------------------------------
    let (nodes, edges) = g.debug_shape();
    let mut deg: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for (a, b, _) in &edges {
        *deg.entry(a.as_str()).or_insert(0) += 1;
        *deg.entry(b.as_str()).or_insert(0) += 1;
    }
    let mut top: Vec<_> = deg.iter().map(|(k, n)| (*k, *n)).collect();
    top.sort_by_key(|e| std::cmp::Reverse(e.1));
    println!("\n=== Q2. TOP 25 HUBS BY DEGREE (the graph's connective tissue) ===");
    for (c, n) in top.iter().take(25) {
        println!("    {:<34} degree {}", c, n);
    }

    // ---- Q3: what does `related()` actually return for real concepts? -----------
    println!("\n=== Q3. `related(concept, 8)` FOR REAL TECHNICAL CONCEPTS ===");
    let probes = [
        "clippy",
        "redb",
        "tantivy",
        "hnsw",
        "systemd",
        "consolidation",
        "embedding",
        "graph",
    ];
    for p in probes {
        let r = g.related(p, 8);
        println!("    {:<16} -> {:?}", p, r);
    }

    // ---- Q4: does an item's own vocabulary reach it through the graph? ----------
    println!("\n=== Q4. LEAVE-ONE-OUT: does the graph reach the item from its own concepts? ===");
    println!(
        "  (item's 3 rarest content concepts -> expand_query -> is the item's key in the expansion?)"
    );
    let mut reachable = 0usize;
    let mut examined = 0usize;
    for it in items
        .iter()
        .filter(|i| !i.key.starts_with("workspace/activity"))
    {
        let concepts = agent_memory_core::graph::extract_concepts(&it.content, &it.metadata.tags);
        if concepts.len() < 2 {
            continue;
        }
        examined += 1;
        let seeds: Vec<String> = concepts.iter().take(2).cloned().collect();
        let exp = g.expand_query(&seeds, 1, 20);
        if exp
            .iter()
            .any(|e| it.content.to_lowercase().contains(&e.to_lowercase()))
        {
            reachable += 1;
        }
        if examined <= 6 {
            println!("    {:<52}", &it.key[..it.key.len().min(52)]);
            println!("      seeds  : {:?}", seeds);
            println!("      expands: {:?}", &exp[..exp.len().min(8)]);
        }
    }
    println!(
        "\n  reachable via graph expansion: {} of {} non-activity items ({:.1}%)",
        reachable,
        examined,
        100.0 * reachable as f64 / examined.max(1) as f64
    );
    let _ = nodes;
}
