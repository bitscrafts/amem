//! Ask the entity graph a question, and print the context it returns.
//!
//! This is the demonstration that the graph does something FOR a query. It reads
//! the materialised graph from the store and returns typed entities with
//! descriptions plus one hop of typed relations — context to accompany retrieval
//! results, never a rewriting of a retrieval query.
//!
//! Usage:
//!   entity_ask <data_dir> <query...>

use agent_memory_core::entity_graph::{EntityRecord, RelationRecord};
use agent_memory_core::entity_reader::{
    ReaderConfig, context_for_query, degree_histogram, entity_by_name, neighbours,
};
use agent_memory_core::store::RedbStore;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("usage: entity_ask <data_dir> <query...>");
        std::process::exit(2);
    }
    let dir = args[0].clone();
    let query = args[1..].join(" ");

    let store = match RedbStore::open(std::path::Path::new(&dir)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("FATAL: cannot open store: {e}");
            std::process::exit(2);
        }
    };

    // Load the whole graph from the tables: for this corpus size that is far
    // cheaper than it sounds, and it keeps the reader a pure function.
    let (entities, relations) = match load_graph(&store) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("FATAL: cannot read the graph: {e}");
            std::process::exit(2);
        }
    };
    if entities.is_empty() {
        eprintln!("the entity graph is empty -- run entity_load first");
        std::process::exit(3);
    }

    println!("=============== ENTITY GRAPH QUERY ===============");
    println!("  store : {dir}");
    println!(
        "  graph : {} entities, {} relations",
        entities.len(),
        relations.len()
    );
    println!("  query : {query:?}");

    // Shape of the graph, reported so "hub-and-spoke vs connected" is visible.
    let hist = degree_histogram(&entities);
    let mut h: Vec<_> = hist.into_iter().collect();
    h.sort_by_key(|(d, _)| *d);
    let isolated = h
        .iter()
        .find(|(d, _)| *d == 0)
        .map(|(_, n)| *n)
        .unwrap_or(0);
    println!(
        "  shape : {} entities have no relations (degree 0); degree histogram (low 6): {}",
        isolated,
        h.iter()
            .take(6)
            .map(|(d, n)| format!("{d}:{n}"))
            .collect::<Vec<_>>()
            .join(" ")
    );

    let cfg = ReaderConfig::default();
    let ctx = context_for_query(&query, &entities, &relations, cfg);

    println!("\n  --- CONTEXT (what a caller adds to retrieved items) ---");
    if ctx.is_empty() {
        println!("    (nothing matched -- reported rather than guessed)");
    } else {
        for c in &ctx.entities {
            println!(
                "    [{}] {}{}",
                c.entity.entity_type,
                c.entity.name,
                if c.name_match { "  (name match)" } else { "" }
            );
            println!(
                "        deg={} items={} matched={:?}",
                c.entity.relation_degree, c.entity.item_degree, c.matched_terms
            );
            println!("        {}", trunc(&c.entity.description, 200));
        }
        if !ctx.relations.is_empty() {
            println!("\n    relations among those entities:");
            for r in &ctx.relations {
                println!(
                    "      {} -> {} ({:.2}): {}",
                    r.source,
                    r.target,
                    r.strength,
                    trunc(&r.description, 100)
                );
            }
        }
    }
    if !ctx.unmatched_terms.is_empty() {
        println!("\n    unmatched terms: {:?}", ctx.unmatched_terms);
    }

    // "what is X / what touches X" -- the two shapes a graph reader earns on.
    if let Some(first) = ctx.entities.first() {
        let name = &first.entity.name;
        println!("\n  --- what TOUCHES {name:?} (one hop, strongest first) ---");
        for r in neighbours(name, &relations, 8) {
            println!(
                "    {} -> {} ({:.2}): {}",
                r.source,
                r.target,
                r.strength,
                trunc(&r.description, 90)
            );
        }
        if let Some(exact) = entity_by_name(name, &entities) {
            println!(
                "\n    exact lookup: [{}] {} (mentioned by {} items)",
                exact.entity_type, exact.name, exact.item_degree
            );
        }
    }

    println!("\n  --- AS PROMPT CONTEXT (pasted into an LLM, verbatim) ---");
    let rendered = ctx.render();
    if rendered.is_empty() {
        println!("    (empty)");
    } else {
        for line in rendered.lines().take(18) {
            println!("    {line}");
        }
    }
}

/// Read every entity and relation out of the store tables.
fn load_graph(store: &RedbStore) -> Result<(Vec<EntityRecord>, Vec<RelationRecord>), String> {
    store.dump_entity_graph().map_err(|e| e.to_string())
}

fn trunc(s: &str, n: usize) -> String {
    let t: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        format!("{t}...")
    } else {
        t
    }
}
