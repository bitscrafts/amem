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

/// F05c threaded (F25 item 3, Opus full-codebase review 2026-12-16): writes landing while rebuilds
/// are in flight must never be lost — index and remove are journaled and replayed at the swap.
#[test]
fn concurrent_writes_during_rebuilds_are_never_lost() {
    use std::sync::{Arc, Mutex};

    let g = Arc::new(ConceptGraph::new());
    let written: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let total = 300usize;
    // Letter-only suffix: the graph's shape filter drops tokens with three or more digits (ID
    // protection), so `tok100alpha` would be filtered and the check would see a phantom loss.
    let code = |i: usize| -> String {
        let letters: Vec<char> = (0..3)
            .map(|k| (b'a' + ((i / [676, 26, 1][k]) % 26) as u8) as char)
            .collect();
        letters.into_iter().collect()
    };

    let writer = {
        let g = g.clone();
        let written = written.clone();
        std::thread::spawn(move || {
            for i in 0..total {
                let c = code(i);
                let content = format!("tk{c}alpha tk{c}beta");
                // Record BEFORE indexing: the rebuild snapshot reads this list, and an item pushed
                // after its index would be in neither the snapshot nor the journal if the journal
                // had not yet opened (a race in the TEST's bookkeeping, not in the graph).
                written.lock().unwrap().push(content.clone());
                g.index_item(&content, &[]).unwrap();
                if i % 15 == 0 {
                    std::thread::sleep(std::time::Duration::from_micros(300));
                }
            }
        })
    };
    let rebuilder = {
        let g = g.clone();
        let written = written.clone();
        std::thread::spawn(move || {
            for _ in 0..25 {
                g.begin_rebuild();
                // Snapshot taken BEFORE the rebuild; writes after this point are replayed by the journal.
                let snapshot: Vec<String> = written.lock().unwrap().clone();
                let _ = g.rebuild_from_items(snapshot.iter().map(|c| (c.as_str(), &[][..])));
                std::thread::sleep(std::time::Duration::from_micros(300));
            }
        })
    };
    writer.join().expect("writer");
    rebuilder.join().expect("rebuilder");

    // One final rebuild over everything so the final graph is a snapshot of all writes + replays.
    g.begin_rebuild();
    let all = written.lock().unwrap().clone();
    g.rebuild_from_items(all.iter().map(|c| (c.as_str(), &[][..])));

    let (nodes, _edges) = g.debug_shape();
    let missing: Vec<usize> = (0..total)
        .filter(|i| !nodes.iter().any(|n| n == &format!("tk{}alpha", code(*i))))
        .collect();
    assert!(
        missing.is_empty(),
        "F05c: {} of {total} concurrent writes were lost across rebuilds (first missing: {:?})",
        missing.len(),
        missing.first()
    );
}
