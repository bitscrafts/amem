//! Load the extraction cache into the store's ENTITY / RELATION tables, and
//! report what landed.
//!
//! Read-only with respect to ITEMS: this writes only the graph tables, which are
//! a derived view. Idempotent — re-run it as extraction progresses.
//!
//! Usage:
//!   entity_load <data_dir> <cache.jsonl> [report]
//!
//! `report` prints the graph's highest-degree entities after loading, so the
//! materialised artifact is inspected rather than assumed.

use agent_memory_core::entity_graph_io::{build_from_cache, table_names};
use agent_memory_core::store::RedbStore;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = args
        .first()
        .cloned()
        .unwrap_or_else(|| "/projects/_tmp/c48-corpus".into());
    let cache = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| "/projects/_tmp/entity-cache.jsonl".into());
    let want_report = args.get(2).map(|s| s == "report").unwrap_or(false);

    println!("=============== ENTITY GRAPH LOAD ===============");
    println!("  store   : {dir}");
    println!("  cache   : {cache}");
    println!("  tables  : {}", table_names().join(", "));

    let built = match build_from_cache(std::path::Path::new(&cache)) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("FATAL: cannot read cache: {e}");
            std::process::exit(2);
        }
    };

    println!("\n  --- built from cache ---");
    println!("    entities       : {}", built.entities.len());
    println!("    relations      : {}", built.relations.len());
    println!("    dangling dropped: {}", built.stats.dangling_dropped);
    println!("    isolated entities: {}", built.stats.isolated_entities);
    println!("    failed records : {}", built.failed_records);
    println!("    unparseable    : {}", built.unparseable_lines);

    let store = match RedbStore::open(std::path::Path::new(&dir)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("FATAL: cannot open store: {e}");
            std::process::exit(2);
        }
    };

    match store.replace_entity_graph(&built.entities, &built.relations) {
        Ok(c) => println!(
            "\n  wrote: {} entities, {} relations",
            c.entities, c.relations
        ),
        Err(e) => {
            eprintln!("FATAL: write failed: {e}");
            std::process::exit(2);
        }
    }

    // READ BACK: a write that cannot be read is not a write.
    match store.entity_graph_counts() {
        Ok(c) => {
            println!(
                "  read back from tables: {} entities, {} relations",
                c.entities, c.relations
            );
            let ok = c.entities == built.entities.len() && c.relations == built.relations.len();
            if !ok {
                eprintln!("  !! MISMATCH between built and stored counts");
            }
            println!("  verified: {ok}");
            if !ok {
                std::process::exit(1);
            }
        }
        Err(e) => {
            eprintln!("FATAL: cannot read back: {e}");
            std::process::exit(2);
        }
    }

    if !want_report {
        return;
    }

    // The materialised graph, inspected. Pick the highest-degree entities and
    // expand around ONE real item to show what a reader would actually receive.
    let mut top: Vec<_> = built.entities.iter().collect();
    top.sort_by_key(|e| std::cmp::Reverse(e.relation_degree));
    println!("\n  --- highest-degree entities (the graph's hubs) ---");
    for e in top.iter().take(18) {
        println!(
            "    [{:<12}] {:<34} deg={:<4} items={}",
            e.entity_type, e.name, e.relation_degree, e.item_degree
        );
        if !e.description.is_empty() {
            println!("        {}", trunc(&e.description, 120));
        }
    }

    println!("\n  --- entity type distribution ---");
    let mut by: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for e in &built.entities {
        *by.entry(e.entity_type.as_str()).or_default() += 1;
    }
    let mut bv: Vec<_> = by.into_iter().collect();
    bv.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
    for (t, n) in bv.iter().take(15) {
        println!("    {t:<14} {n}");
    }

    // End-to-end expansion on a REAL item from the corpus, so the reader's
    // output shape is demonstrated with real data rather than described.
    if let Some(seed) = top.first().and_then(|e| e.items.first()) {
        let keys = vec![seed.clone()];
        match store.expand_entity_graph(&keys, 40) {
            Ok(x) => {
                println!("\n  --- expansion for item {seed} ---");
                println!(
                    "    entities={} relations={} undescribed_skipped={}",
                    x.entities.len(),
                    x.relations.len(),
                    x.undescribed_skipped
                );
                for e in x.entities.iter().take(6) {
                    println!("    * [{}] {}", e.entity_type, e.name);
                    println!("        {}", trunc(&e.description, 130));
                }
                for r in x.relations.iter().take(6) {
                    println!(
                        "    ~ {} -> {} ({:.2}): {}",
                        r.source,
                        r.target,
                        r.strength,
                        trunc(&r.description, 90)
                    );
                }
            }
            Err(e) => println!("  expansion failed: {e}"),
        }
    }
}

fn trunc(s: &str, n: usize) -> String {
    let t: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        format!("{t}...")
    } else {
        t
    }
}
