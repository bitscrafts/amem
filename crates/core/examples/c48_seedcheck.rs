//! DIAGNOSTIC: do the seed terms even exist as graph nodes?
//!
//! A doubt raised by a vacuous test. The C48 sweep takes each item's seed terms
//! from `eval::rarest_terms` → `candidate_terms`, which is built from **key
//! segments and non-`type:` tags**. The graph's nodes, however, come from
//! `graph::concept_sequence`, which tokenizes **content and tags** on
//! non-alphanumeric characters.
//!
//! A key segment like `concept-graph-drift` is ONE eval term but the graph holds
//! `concept`, `graph`, `drift` — three separate nodes. If the seed terms are
//! mostly not graph nodes, then `expand_query` is being handed terms it cannot
//! resolve, and the 1.6% recovery might be measuring **broken seeding** rather
//! than the lane's real capability. That distinction decides whether C48 is
//! "the mechanism cannot work" or "I measured the wrong thing".
//!
//! Usage: `c48_seedcheck <data_dir>`

use agent_memory_core::eval::{candidate_terms, document_frequencies, rarest_terms};
use agent_memory_core::graph::ConceptGraph;
use agent_memory_core::graph_lane::load_corpus;

fn main() {
    let dir = std::env::args()
        .nth(1)
        .expect("usage: c48_seedcheck <data_dir>");
    let items = load_corpus(&std::path::PathBuf::from(dir));
    println!("corpus: {} items\n", items.len());

    // Every node the graph actually holds.
    let graph = ConceptGraph::new();
    graph.rebuild_from_items(
        items
            .iter()
            .map(|i| (i.content.as_str(), i.metadata.tags.as_slice())),
    );
    let (nodes, _edges) = graph.debug_shape();
    let node_set: std::collections::HashSet<&str> = nodes.iter().map(|s| s.as_str()).collect();
    println!("graph nodes: {}", nodes.len());

    let df = document_frequencies(&items);

    // Per item: how many of its 2 rarest terms are resolvable in the graph?
    let mut total_seeds = 0usize;
    let mut resolvable = 0usize;
    let mut items_with_zero = 0usize;
    let mut items_with_all = 0usize;

    for item in &items {
        let seeds = rarest_terms(item, &df, 2);
        if seeds.is_empty() {
            continue;
        }
        let hits = seeds
            .iter()
            .filter(|t| node_set.contains(t.as_str()))
            .count();
        total_seeds += seeds.len();
        resolvable += hits;
        if hits == 0 {
            items_with_zero += 1;
        }
        if hits == seeds.len() {
            items_with_all += 1;
        }
    }

    println!("\n--- are the SEED TERMS graph nodes? ---");
    println!("  seed terms examined : {total_seeds}");
    println!(
        "  resolvable in graph : {resolvable} ({:.1}%)",
        100.0 * resolvable as f64 / total_seeds.max(1) as f64
    );
    println!(
        "  items with ZERO resolvable seeds : {items_with_zero} ({:.1}%)",
        100.0 * items_with_zero as f64 / items.len() as f64
    );
    println!(
        "  items with ALL seeds resolvable  : {items_with_all} ({:.1}%)",
        100.0 * items_with_all as f64 / items.len() as f64
    );

    // If the terms are unresolvable because of the SEGMENT-SPLITTING mismatch
    // rather than genuine absence, then the graph DOES hold the parts.
    let mut parts_present = 0usize;
    let mut whole_present = 0usize;
    let mut example = 0;
    for item in items.iter().take(400) {
        let seeds = rarest_terms(item, &df, 2);
        for s in &seeds {
            if node_set.contains(s.as_str()) {
                whole_present += 1;
                continue;
            }
            // Would the graph hold the tokenized PARTS of this term?
            let parts: Vec<String> = s
                .split(|c: char| !c.is_alphanumeric())
                .filter(|p| p.len() >= 4)
                .map(|p| p.to_lowercase())
                .collect();
            let any = parts.iter().any(|p| node_set.contains(p.as_str()));
            if any {
                parts_present += 1;
                if example < 6 {
                    println!("    note: {s:?} not a node, but its parts are: {parts:?}");
                    example += 1;
                }
            }
        }
    }
    println!("\n--- why unresolvable (first 400 items) ---");
    println!("  seed term IS a node                  : {whole_present}");
    println!("  seed term is NOT a node, but a PART is: {parts_present}");

    // The alternative seeding the register actually describes: concepts FROM the
    // item (content tokens), which are graph nodes by construction.
    let mut concept_seeds_total = 0usize;
    let mut concept_seeds_resolvable = 0usize;
    for item in &items {
        let concepts =
            agent_memory_core::graph::extract_concepts(&item.content, &item.metadata.tags);
        for c in concepts.iter().take(2) {
            concept_seeds_total += 1;
            if node_set.contains(c.as_str()) {
                concept_seeds_resolvable += 1;
            }
        }
    }
    println!("\n--- control: CONTENT-derived concepts as seeds ---");
    println!(
        "  resolvable : {concept_seeds_resolvable}/{concept_seeds_total} ({:.1}%)",
        100.0 * concept_seeds_resolvable as f64 / concept_seeds_total.max(1) as f64
    );

    let _ = candidate_terms; // keep the import meaningful
}
