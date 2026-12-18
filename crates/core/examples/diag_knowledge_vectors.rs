//! DEF-066 diagnosis: which live items have no stored vector (and are therefore invisible to the
//! semantic lane)? Reads a COPY of a store; refuses a locked (live) file.
//! Usage: cargo run -p agent-memory-core --example diag_knowledge_vectors -- <copy.redb>

use agent_memory_core::store::schema;
use agent_memory_core::telemetry::is_telemetry_key;
use agent_memory_core::types::MemoryItem;
use redb::{Database, ReadableTable};

fn main() {
    let path = match std::env::args_os().nth(1) {
        Some(p) => std::path::PathBuf::from(p),
        None => {
            eprintln!("usage: diag_knowledge_vectors <copy.redb>");
            std::process::exit(2);
        }
    };
    let db = match Database::open(&path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("REFUSE: cannot open {} ({e}); pass a COPY", path.display());
            std::process::exit(3);
        }
    };
    let rtxn = db.begin_read().expect("read txn");
    let items = rtxn.open_table(schema::ITEMS).expect("items");
    let vectors = rtxn.open_table(schema::VECTORS).expect("vectors");
    let (mut k_yes, mut k_no, mut t_yes, mut t_no) = (0u64, 0u64, 0u64, 0u64);
    let (mut h_yes, mut h_no, mut nk_yes, mut nk_no) = (0u64, 0u64, 0u64, 0u64);
    let mut nk_missing: Vec<(String, String)> = Vec::new();
    let mut topics: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
    let mut missing_k: Vec<(String, String, Vec<String>, usize)> = Vec::new();
    let mut missing_t: Vec<String> = Vec::new();
    for row in items.iter().expect("iter") {
        let (k, v) = row.expect("row");
        let key = k.value().to_string();
        let item: MemoryItem = bincode::deserialize(v.value()).expect("decode item");
        let has_vec = vectors.get(key.as_str()).expect("vec get").is_some();
        *topics.entry(item.metadata.topic.clone()).or_insert(0) += 1;
        if is_telemetry_key(&key) {
            if has_vec {
                t_yes += 1
            } else {
                t_no += 1;
                if missing_t.len() < 10 {
                    missing_t.push(key)
                }
            }
        } else if key.starts_with("amem-hold/") {
            if has_vec { h_yes += 1 } else { h_no += 1 }
        } else if has_vec {
            k_yes += 1;
            nk_yes += 1;
        } else {
            k_no += 1;
            nk_no += 1;
            if nk_missing.len() < 40 {
                nk_missing.push((key.clone(), item.content.chars().take(60).collect()));
            }
            if missing_k.len() < 40 {
                missing_k.push((
                    key.clone(),
                    item.content.chars().take(80).collect(),
                    item.metadata.tags.clone(),
                    item.content.len(),
                ));
            }
        }
    }
    println!(
        "live_items knowledge_with_vector={k_yes} knowledge_without_vector={k_no} telemetry_with_vector={t_yes} telemetry_without_vector={t_no}"
    );
    for want in std::env::args().skip(2) {
        match items.get(want.as_str()).expect("get") {
            Some(g) => {
                let item: MemoryItem = bincode::deserialize(g.value()).expect("decode");
                let has_vec = vectors.get(want.as_str()).expect("vec").is_some();
                println!(
                    "KEY {want} exists topic={} has_vector={has_vec} tags={:?} content={:?}",
                    item.metadata.topic,
                    item.metadata.tags,
                    item.content.chars().take(90).collect::<String>()
                );
            }
            None => println!("KEY {want} MISSING from items"),
        }
    }
    println!("hold_inbox amem-hold: with_vector={h_yes} without_vector={h_no}");
    println!("knowledge_non_hold: with_vector={nk_yes} without_vector={nk_no}");
    println!("non-hold knowledge missing vectors (sample): {nk_missing:?}");
    let mut tv: Vec<(&String, &u64)> = topics.iter().collect();
    tv.sort_by_key(|(_, n)| std::cmp::Reverse(**n));
    println!("topics (top 12): {:?}", &tv[..tv.len().min(12)]);
    println!("knowledge missing vectors (sample up to 40):");
    for (k, c, tags, len) in &missing_k {
        println!("  {k}  len={len} tags={tags:?}  content={c:?}");
    }
    println!("telemetry missing vectors (sample up to 10): {missing_t:?}");
}
