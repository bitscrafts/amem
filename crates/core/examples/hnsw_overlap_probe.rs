//! DEF-019 / NEED-013 — what does the parallel HNSW rebuild cost in ranking?
//!
//! The parallel rebuild is not deterministic (`hnsw_rs::parallel_insert` over batches), so two
//! rebuilds of the SAME vectors give different approximate graphs. This probe measures how much that
//! difference reaches the answers:
//!
//!   * overlap@k between two independent full rebuilds (same vectors, same order);
//!   * recall@k of each build against the EXACT top-k (brute-force cosine over every vector).
//!
//! Usage:  hnsw_overlap_probe <data_dir_copy> [n_queries=20] [k=10]
//!
//! Point it at a COPY of the store (redb is single-writer; the running service holds the live one).
//! Prints TAB-separated `probe<TAB>name<TAB>value` rows and a final mean line.

use std::collections::HashSet;

use agent_memory_core::store::RedbStore;
use agent_memory_core::vector::VectorBackend;
use agent_memory_core::vector::hnsw_backend::HnswBackend;

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let (mut dot, mut na, mut nb) = (0f64, 0f64, 0f64);
    for (x, y) in a.iter().zip(b.iter()) {
        dot += (*x as f64) * (*y as f64);
        na += (*x as f64) * (*x as f64);
        nb += (*y as f64) * (*y as f64);
    }
    let den = (na.sqrt() * nb.sqrt()).max(1e-12);
    (dot / den) as f32
}

fn brute_top(items: &[(String, Vec<f32>)], q: &[f32], k: usize) -> Vec<String> {
    let mut scored: Vec<(f32, &str)> = items
        .iter()
        .map(|(key, emb)| (cosine(q, emb), key.as_str()))
        .collect();
    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.1.cmp(b.1))
    });
    scored
        .into_iter()
        .take(k)
        .map(|(_, key)| key.to_string())
        .collect()
}

fn overlap(a: &[String], b: &[String]) -> usize {
    let set: HashSet<&String> = a.iter().collect();
    b.iter().filter(|k| set.contains(k)).count()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let Some(dir) = args.get(1) else {
        eprintln!("usage: hnsw_overlap_probe <data_dir_copy> [n_queries=20] [k=10]");
        std::process::exit(2);
    };
    let n_queries: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(20);
    let k: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(10);

    let store = RedbStore::open(std::path::Path::new(dir)).expect("open copy");
    let items = store.all_vectors().expect("all_vectors");
    if items.is_empty() {
        eprintln!("no vectors in {dir}");
        std::process::exit(2);
    }
    let dim = items[0].1.len();
    println!("probe\tvectors\t{}", items.len());
    println!("probe\tdim\t{dim}");
    println!("probe\tqueries\t{n_queries}");
    println!("probe\tk\t{k}");

    // Two independent full rebuilds of the same vector list, in the same order.
    let build = |label: &str| -> HnswBackend {
        let started = std::time::Instant::now();
        let backend = HnswBackend::new(items.len() + 1024);
        backend.rebuild(&items).expect("rebuild");
        println!(
            "probe\tbuild_{label}_s\t{:.1}",
            started.elapsed().as_secs_f64()
        );
        backend
    };
    let b1 = build("1");
    let b2 = build("2");

    let step = (items.len() / n_queries).max(1);
    let (mut sum_overlap, mut sum_recall1, mut sum_recall2) = (0f64, 0f64, 0f64);
    let mut q_n = 0usize;
    for i in 0..n_queries {
        let idx = (i * step) % items.len();
        let query = &items[idx].1;
        let r1: Vec<String> = b1
            .search(query, k)
            .expect("search 1")
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        let r2: Vec<String> = b2
            .search(query, k)
            .expect("search 2")
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        let exact = brute_top(&items, query, k);
        let ov = overlap(&r1, &r2) as f64 / k as f64;
        let rec1 = overlap(&r1, &exact) as f64 / k as f64;
        let rec2 = overlap(&r2, &exact) as f64 / k as f64;
        sum_overlap += ov;
        sum_recall1 += rec1;
        sum_recall2 += rec2;
        q_n += 1;
        println!(
            "query\t{}\toverlap12\t{:.2}\trecall1\t{:.2}\trecall2\t{:.2}",
            items[idx].0, ov, rec1, rec2
        );
    }
    let n = q_n.max(1) as f64;
    println!(
        "mean\toverlap@{}_between_rebuilds\t{:.3}",
        k,
        sum_overlap / n
    );
    println!(
        "mean\trecall@{}_build1_vs_brute_force\t{:.3}",
        k,
        sum_recall1 / n
    );
    println!(
        "mean\trecall@{}_build2_vs_brute_force\t{:.3}",
        k,
        sum_recall2 / n
    );
}
