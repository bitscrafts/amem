//! F05/F06 (Opus full-codebase review 2026-12-16): derived-index integrity.
//! - a concept-graph rebuild replays the writes that arrive while it is in flight (F05c);
//! - a runtime HNSW tombstone rebuild uses the RAW vectors handed by the caller (F05b);
//! - the fulltext index reports its document count and stamps its version after a repopulate (F06).

use std::path::PathBuf;

use agent_memory_core::fulltext::FulltextIndex;
use agent_memory_core::graph::ConceptGraph;
use agent_memory_core::vector::VectorBackend;
use agent_memory_core::vector::hnsw_backend::HnswBackend;

fn tmp(sub: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "amem-f05f06-{sub}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn concept_graph_rebuild_replays_writes_during_the_window() {
    let g = ConceptGraph::new();
    g.index_item("alpha beta gamma", &[]).unwrap();
    g.index_item("walrus wombat", &[]).unwrap();

    // The rebuild window opens BEFORE the snapshot is taken (what memory::build_concept_graph does).
    g.begin_rebuild();
    let snapshot: Vec<(&str, Vec<String>)> =
        vec![("alpha beta gamma", vec![]), ("walrus wombat", vec![])];

    // Writes that land while the new graph is being built: one insert, one removal.
    g.index_item("xylophone yak zucchini", &[]).unwrap();
    g.remove_item("walrus wombat", &[]);

    let n = g.rebuild_from_items(snapshot.iter().map(|(c, t)| (*c, t.as_slice())));
    assert_eq!(n, 2, "the rebuild indexed the snapshot's two items");

    let (nodes, _edges) = g.debug_shape();
    assert!(
        nodes.iter().any(|n| n == "xylophone"),
        "a concept written during the rebuild must survive the swap (F05c): {nodes:?}"
    );
    assert!(
        nodes.iter().any(|n| n == "alpha"),
        "the snapshot's concepts must be present: {nodes:?}"
    );
    assert!(
        !nodes.iter().any(|n| n == "walrus"),
        "a removal during the rebuild must be replayed too: {nodes:?}"
    );
}

#[test]
fn runtime_rebuild_uses_raw_vectors() {
    let b = HnswBackend::with_calibration(1000, 4);
    let v = |i: usize| -> Vec<f32> { (0..8).map(|j| ((i * 8 + j) as f32) * 0.1).collect() };
    for i in 0..5 {
        b.insert(&format!("k{i}"), &v(i)).unwrap();
    }
    for i in 1..5 {
        b.remove(&format!("k{i}")).unwrap();
    }
    let raw: Vec<(String, Vec<f32>)> = vec![("k0".to_string(), v(0))];
    b.begin_rebuild();
    let rebuilt = b.maybe_rebuild_from(&raw).unwrap();
    assert!(
        rebuilt,
        "4 tombstones over 1 live vector must trigger the rebuild"
    );
    assert_eq!(b.len(), 1, "only the live key remains");
    let res = b.search(&v(0), 3).unwrap();
    assert!(
        res.iter().any(|(k, _)| k == "k0"),
        "the live key must still be found after the raw rebuild: {res:?}"
    );
}

#[test]
fn fulltext_reports_docs_and_stamps_after_repopulate() {
    let dir = tmp("ft");
    let ft = FulltextIndex::open_or_create(&dir).unwrap();
    ft.index_item("k1", "hello world scheduler", &[]).unwrap();
    ft.commit().unwrap();
    assert_eq!(ft.doc_count(), 1, "doc_count must see the committed doc");
    ft.stamp_version();
    drop(ft); // tantivy holds a writer lock for the lifetime of the handle
    let again = FulltextIndex::open_or_create(&dir).unwrap();
    assert!(
        !again.reindex_required(),
        "a stamped index must not ask for a repopulate"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
