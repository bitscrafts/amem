//! NEED-004 — the HNSW graph is dumped after a rebuild and restored on the next boot, reconciled with the
//! items written since the dump instead of re-inserting the whole corpus.
//!
//! The proof that the RESTORE path ran (not a second full rebuild) is the dump's own id table: a rebuild
//! assigns ids in the order of the items it is given, while a restore keeps the ids the dump already has.
//! The second call below is handed the items in REVERSE order, so a full rebuild would give `seed-0` the
//! last id, and only a restore can keep it at 0.

use agent_memory_core::vector::VectorBackend;
use agent_memory_core::vector::hnsw_backend::HnswBackend;

const DIM: usize = 32;

fn emb(seed: u32, dim: usize) -> Vec<f32> {
    (0..dim)
        .map(|i| (((seed as usize * 31 + i * 17) % 101) as f32 / 101.0) - 0.5)
        .collect()
}

fn unique_dir(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "amem-hnsw-cache-{tag}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn ids_of(keys_path: &std::path::Path) -> std::collections::HashMap<String, usize> {
    let body = std::fs::read_to_string(keys_path).expect("index.keys");
    body.lines()
        .skip(1)
        .filter_map(|l| l.split_once('\t'))
        .filter_map(|(id, k)| Some((k.to_string(), id.parse::<usize>().ok()?)))
        .collect()
}

#[test]
fn the_dumped_graph_is_restored_and_reconciled_with_what_changed() {
    let dir = unique_dir("restore");
    let cache = dir.join("hnsw-cache");

    // Boot 1: a full rebuild dumps the graph.
    let first: Vec<(String, Vec<f32>)> = (0..30u32)
        .map(|s| (format!("seed-{s:02}"), emb(s, DIM)))
        .collect();
    let b1 = HnswBackend::with_calibration_dir(1024, 4, dir.clone());
    b1.begin_rebuild();
    b1.rebuild(&first).expect("rebuild 1");
    assert_eq!(b1.len(), 30);
    assert!(cache.join("index.hnsw.graph").is_file(), "graph dumped");
    assert!(cache.join("index.hnsw.data").is_file(), "data dumped");
    let ids1 = ids_of(&cache.join("index.keys"));
    assert_eq!(
        ids1.get("seed-00"),
        Some(&0),
        "first boot assigns ids in order"
    );

    // Boot 2: one item removed, one new item added, and the rest handed over in REVERSE order.
    let mut second: Vec<(String, Vec<f32>)> = first
        .iter()
        .filter(|(k, _)| k != "seed-07")
        .cloned()
        .collect();
    second.push(("new-99".to_string(), emb(999, DIM)));
    second.reverse();

    let b2 = HnswBackend::with_calibration_dir(1024, 4, dir.clone());
    b2.begin_rebuild();
    b2.rebuild(&second).expect("rebuild 2 (restore)");

    // The removed item is gone, the new one is in, and the count is right.
    assert_eq!(b2.len(), 30, "29 surviving + 1 new");
    assert!(
        b2.get_embedding("seed-07").expect("get").is_none(),
        "removed key is a tombstone"
    );
    assert!(
        b2.get_embedding("new-99").expect("get").is_some(),
        "new key inserted"
    );

    // The restore kept the dump's ids — a full rebuild of the reversed list could not.
    let ids2 = ids_of(&cache.join("index.keys"));
    assert_eq!(
        ids2.get("seed-00"),
        Some(&0),
        "seed-00 kept its dumped id: the restore path ran (a rebuild of the reversed list would not)"
    );
    assert!(
        ids2.contains_key("new-99"),
        "the reconciled dump now carries the new key too"
    );
    assert!(
        !ids2.contains_key("seed-07"),
        "the removed key left the id table"
    );

    // And search still finds the exact vector it was given.
    let hits = b2.search(&emb(999, DIM), 3).expect("search");
    assert!(
        hits.iter().any(|(k, _)| k == "new-99"),
        "nearest of a new vector is itself: {:?}",
        hits.iter().map(|(k, _)| k).collect::<Vec<_>>()
    );
}

#[test]
fn a_cache_that_does_not_match_the_items_is_ignored_not_trusted() {
    // A dump from a different corpus (same directory, different keys) must NOT be used: the restore
    // declines when most of its keys are gone and the caller does the full rebuild.
    let dir = unique_dir("stale");
    let cache = dir.join("hnsw-cache");
    let first: Vec<(String, Vec<f32>)> = (0..10u32)
        .map(|s| (format!("old-{s}"), emb(s, DIM)))
        .collect();
    let b1 = HnswBackend::with_calibration_dir(64, 4, dir.clone());
    b1.begin_rebuild();
    b1.rebuild(&first).expect("rebuild old");
    assert!(cache.join("index.keys").is_file());

    let other: Vec<(String, Vec<f32>)> = (0..10u32)
        .map(|s| (format!("other-{s}"), emb(s + 500, DIM)))
        .collect();
    let b2 = HnswBackend::with_calibration_dir(64, 4, dir.clone());
    b2.begin_rebuild();
    b2.rebuild(&other).expect("rebuild other");
    assert_eq!(b2.len(), 10);
    assert!(b2.get_embedding("old-0").expect("get").is_none());
    assert!(b2.get_embedding("other-0").expect("get").is_some());
    let ids = ids_of(&cache.join("index.keys"));
    assert!(
        ids.contains_key("other-0") && !ids.contains_key("old-0"),
        "the dump is the new corpus now"
    );
}
