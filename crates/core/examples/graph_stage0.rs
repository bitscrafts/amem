//! Stage-0 harness diagnostics: settle opus's F1 and F2 findings by measurement.
//!
//! F1 CLAIM: the leave-one-out harness mostly measures its own leave-one-out step,
//! because `ContentConcepts` picks seeds with df=1 (rarest-first), and removing the
//! item deletes those seeds' nodes, so expansion is empty regardless of scoring.
//!
//! F2 CLAIM: `GraphInner::df` counts OCCURRENCES, not items, because `index_item`
//! loops over the non-deduplicated `concept_sequence`.
//!
//! Usage: `graph_stage0 <data_dir>`

use agent_memory_core::graph::ConceptGraph;
use agent_memory_core::graph_lane::{SeedMode, load_corpus};

fn main() {
    let dir = std::env::args()
        .nth(1)
        .expect("usage: graph_stage0 <data_dir>");
    let items = load_corpus(&std::path::PathBuf::from(&dir));
    let n = items.len();
    println!("corpus: {n} items");

    // ---- item-level df over CONTENT concepts (the correct marginal) -----------
    let mut item_df: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    for it in &items {
        for c in agent_memory_core::graph::extract_concepts(&it.content, &it.metadata.tags) {
            *item_df.entry(c).or_insert(0) += 1;
        }
    }

    // ---- build the REAL graph, so this measurement reflects whatever
    // ---- `ConceptGraph::index_item` actually does today, not a hand
    // ---- reconstruction of the pre-fix bug. Before spec-09's fix,
    // ---- `graph_df` below is inflated exactly like the old hand-rolled
    // ---- `occ_df` was; after the fix it must equal `item_df` exactly.
    let graph = ConceptGraph::new();
    let indexed = graph.rebuild_from_items(
        items
            .iter()
            .map(|i| (i.content.as_str(), i.metadata.tags.as_slice())),
    );
    assert_eq!(indexed, n, "every item must be indexed");
    let graph_df = graph.debug_df();

    // ---- F2: does the graph's own df disagree with item_df? -------------------
    let mut inflated = 0usize;
    let mut compared = 0usize;
    let mut worst: Vec<(String, u32, u32)> = Vec::new();
    for (c, &occ) in &graph_df {
        if let Some(&real) = item_df.get(c) {
            compared += 1;
            if occ > real {
                inflated += 1;
                worst.push((c.clone(), real, occ));
            }
        }
    }
    worst.sort_by_key(|e| std::cmp::Reverse(e.2));
    println!("\n=== F2. df COUNTS OCCURRENCES, NOT ITEMS ===");
    println!("  concepts compared      : {compared}");
    println!(
        "  inflated (graph_df > items) : {inflated}  ({:.1}%)",
        100.0 * inflated as f64 / compared.max(1) as f64
    );
    println!("  worst offenders (concept, item-df, graph df):");
    for (c, real, occ) in worst.iter().take(10) {
        println!("    {c:<28} items={real:<6} graph_df={occ}");
    }
    // How many concepts cross the hub cap ONLY because of inflation?
    let cap = (n as f64 * 0.20).floor().max(8.0) as u32;
    let cross_by_item = item_df.values().filter(|&&d| d > cap).count();
    let cross_by_graph = graph_df.values().filter(|&&d| d > cap).count();
    println!("  hub cap (0.20*N)       : {cap}");
    println!("  concepts over cap by ITEM-df  : {cross_by_item}");
    println!("  concepts over cap by GRAPH-df : {cross_by_graph}");

    // ---- F1: the seed histogram the harness actually produces ----------------
    // Reproduce ContentConcepts seed selection exactly: ascending content df.
    let content_df = item_df.clone();
    let mut df1_seeds = 0usize;
    let mut ge2_seeds = 0usize;
    let mut no_seed = 0usize;
    let mut first_seed_all_df1 = 0usize;
    for it in &items {
        let mut c = agent_memory_core::graph::extract_concepts(&it.content, &it.metadata.tags);
        if c.is_empty() {
            no_seed += 1;
            continue;
        }
        c.sort_by(|a, b| {
            let da = content_df.get(a).copied().unwrap_or(0);
            let db = content_df.get(b).copied().unwrap_or(0);
            da.cmp(&db)
                .then_with(|| b.len().cmp(&a.len()))
                .then_with(|| a.cmp(b))
        });
        // DEFAULT_SEED_TERMS = 2
        let chosen: Vec<&String> = c.iter().take(2).collect();
        let all1 = chosen
            .iter()
            .all(|t| content_df.get(*t).copied().unwrap_or(0) == 1);
        if all1 {
            first_seed_all_df1 += 1;
        }
        for t in &chosen {
            let d = content_df.get(*t).copied().unwrap_or(0);
            if d == 1 {
                df1_seeds += 1;
            } else {
                ge2_seeds += 1;
            }
        }
    }
    println!("\n=== F1. THE HARNESS'S SEEDS ARE MOSTLY df=1 ===");
    println!("  items with no concepts          : {no_seed}");
    println!("  seeds with df=1 (die under LOO) : {df1_seeds}");
    println!("  seeds with df>=2 (survive)      : {ge2_seeds}");
    println!(
        "  share df=1                      : {:.1}%",
        100.0 * df1_seeds as f64 / (df1_seeds + ge2_seeds).max(1) as f64
    );
    println!("  items whose BOTH seeds are df=1 : {first_seed_all_df1}  <- expansion forced empty");
    println!(
        "  -> {:.1}% of all items get ZERO expansion regardless of scoring",
        100.0 * first_seed_all_df1 as f64 / n as f64
    );

    // ---- sanity: how many seeds would the PROPOSED rule (2..=5%N) give? -------
    let hi = ((n as f64 * 0.05).floor() as u32).max(2);
    let mut eligible = 0usize;
    for it in &items {
        if agent_memory_core::graph::extract_concepts(&it.content, &it.metadata.tags)
            .iter()
            .any(|c| {
                let d = content_df.get(c).copied().unwrap_or(0);
                d >= 2 && d <= hi
            })
        {
            eligible += 1;
        }
    }
    println!("\n=== proposed seed rule (2 <= df <= {hi}) ===");
    println!(
        "  items with >=1 eligible seed: {eligible} of {n} ({:.1}%)",
        100.0 * eligible as f64 / n as f64
    );
    let _ = SeedMode::ContentConcepts;
    println!(
        "\ngraph nodes={} edges={}",
        graph.node_count(),
        graph.edge_count()
    );
}
