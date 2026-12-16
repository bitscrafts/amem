//! NEED-004 — the HNSW graph is dumped after a full rebuild and restored on the next boot, reconciled with
//! the items written since the dump instead of re-inserting the whole corpus.
//!
//! The proof that the RESTORE path ran (not a second full rebuild) is the dump's own id table: a full
//! rebuild assigns ids in the order of the items it is given and re-dumps, while a restore keeps the ids the
//! dump has and leaves the dump alone. The second boot below is handed the items in REVERSE order, so a full
//! rebuild would give `seed-00` the last id and write that to the keys file; a restore leaves it at 0.
//!
//! Reviews after the first version (2026-12-16) named the cases the first two tests could not see: a changed
//! vector under the same key (N4-2), a runtime rebuild after a restore (N4-1), a second-generation restore
//! (N4-3) and a keys table that disagrees with the graph (N4-4).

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

/// `key -> id` out of the dump's sidecar (`id\tkey\thash` per line, one header line).
fn ids_of(keys_path: &std::path::Path) -> std::collections::HashMap<String, usize> {
    let body = std::fs::read_to_string(keys_path).expect("index.keys");
    body.lines()
        .skip(1)
        .filter_map(|l| {
            let mut it = l.splitn(3, '\t');
            let (id, key) = (it.next()?, it.next()?);
            Some((key.to_string(), id.parse::<usize>().ok()?))
        })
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

    // A restore does NOT rewrite the dump: the id table is still boot 1's. (A full rebuild of the reversed
    // list would have written seed-00 as the last id, and new-99 into the table.)
    let ids2 = ids_of(&cache.join("index.keys"));
    assert_eq!(
        ids2.get("seed-00"),
        Some(&0),
        "the restore kept the dump's ids and did not re-dump"
    );
    assert!(
        !ids2.contains_key("new-99"),
        "no re-dump after a restore: the dump is still the full-rebuild one"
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
fn a_changed_vector_under_the_same_key_is_reinserted_not_answered_from_the_dump() {
    // N4-2: an upsert re-embeds under the SAME key. The dump holds the old vector; the restored graph must
    // answer with the new one.
    let dir = unique_dir("changed-vector");
    let cache = dir.join("hnsw-cache");
    let first: Vec<(String, Vec<f32>)> = (0..12u32)
        .map(|s| (format!("k-{s:02}"), emb(s, DIM)))
        .collect();
    let b1 = HnswBackend::with_calibration_dir(64, 4, dir.clone());
    b1.begin_rebuild();
    b1.rebuild(&first).expect("rebuild 1");

    // Boot 2: k-00 is now a DIFFERENT vector (seed 777).
    let mut second: Vec<(String, Vec<f32>)> = first.clone();
    second[0] = ("k-00".to_string(), emb(777, DIM));
    let b2 = HnswBackend::with_calibration_dir(64, 4, dir.clone());
    b2.begin_rebuild();
    b2.rebuild(&second)
        .expect("rebuild 2 (restore with one changed vector)");
    assert_eq!(b2.len(), 12);

    let hits = b2.search(&emb(777, DIM), 3).expect("search");
    assert_eq!(
        hits.first().map(|(k, _)| k.as_str()),
        Some("k-00"),
        "the changed vector must be the nearest to k-00: {:?}",
        hits
    );
    let old_hits = b2.search(&emb(0, DIM), 3).expect("search old vector");
    assert_ne!(
        old_hits.first().map(|(k, _)| k.as_str()),
        Some("k-00"),
        "the OLD vector must no longer answer for k-00: {:?}",
        old_hits
    );
    // and the quantized side map follows the new vector too
    let got = b2.get_embedding("k-00").expect("get").expect("present");
    let want = emb(777, DIM);
    let err: f32 = got
        .iter()
        .zip(want.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    assert!(
        err < 0.15,
        "side map holds the new vector (max comp error {err})"
    );
    assert!(cache.join("index.keys").is_file());
}

#[test]
fn a_runtime_rebuild_after_a_restore_is_a_real_rebuild() {
    // N4-1: only the boot rebuild restores. A second rebuild on the same backend (consolidation,
    // recalibration) must rebuild from the vectors it is handed, and its dump is the new id table.
    let dir = unique_dir("runtime-rebuild");
    let cache = dir.join("hnsw-cache");
    let first: Vec<(String, Vec<f32>)> = (0..20u32)
        .map(|s| (format!("seed-{s:02}"), emb(s, DIM)))
        .collect();
    let b1 = HnswBackend::with_calibration_dir(64, 4, dir.clone());
    b1.begin_rebuild();
    b1.rebuild(&first).expect("rebuild 1");

    let b2 = HnswBackend::with_calibration_dir(64, 4, dir.clone());
    b2.begin_rebuild();
    let reversed: Vec<(String, Vec<f32>)> = first.iter().rev().cloned().collect();
    b2.rebuild(&reversed).expect("boot rebuild (restore)");
    assert_eq!(
        ids_of(&cache.join("index.keys")).get("seed-00"),
        Some(&0),
        "the boot rebuild restored the dump (ids as dumped)"
    );

    // Second rebuild in the SAME process: must be a full rebuild over `reversed`, whose ids put seed-00 last.
    b2.rebuild(&reversed).expect("runtime rebuild");
    assert_eq!(b2.len(), 20);
    assert_eq!(
        ids_of(&cache.join("index.keys")).get("seed-00"),
        Some(&19),
        "a runtime rebuild is a full rebuild (ids assigned in the order handed in) and re-dumps"
    );
}

#[test]
fn a_keys_table_that_disagrees_with_the_graph_is_refused() {
    // N4-4: the cheap integrity check — a dump written by a full rebuild has one point per id in the keys
    // file. A keys file that lost a line (a crash between the two writes) must decline the dump.
    let dir = unique_dir("mismatch");
    let cache = dir.join("hnsw-cache");
    let first: Vec<(String, Vec<f32>)> = (0..10u32)
        .map(|s| (format!("seed-{s:02}"), emb(s, DIM)))
        .collect();
    let b1 = HnswBackend::with_calibration_dir(64, 4, dir.clone());
    b1.begin_rebuild();
    b1.rebuild(&first).expect("rebuild 1");

    // truncate the keys file by one line
    let body = std::fs::read_to_string(cache.join("index.keys")).expect("keys");
    let mut lines: Vec<&str> = body.lines().collect();
    lines.pop();
    std::fs::write(cache.join("index.keys"), lines.join("\n") + "\n").expect("rewrite keys");

    let b2 = HnswBackend::with_calibration_dir(64, 4, dir.clone());
    b2.begin_rebuild();
    b2.rebuild(&first)
        .expect("rebuild 2 (declines the cache, rebuilds)");
    assert_eq!(b2.len(), 10);
    for s in 0..10u32 {
        assert!(
            b2.get_embedding(&format!("seed-{s:02}"))
                .expect("get")
                .is_some(),
            "full rebuild restored every key"
        );
    }
    assert_eq!(
        ids_of(&cache.join("index.keys")).len(),
        10,
        "the rebuild rewrote a consistent dump"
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
