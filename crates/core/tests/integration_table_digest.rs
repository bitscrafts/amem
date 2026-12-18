//! spec-41: the digester covers every schema table, is reproducible, and detects a change made
//! to a copy of the store.

use agent_memory_core::store::RedbStore;
use agent_memory_core::store::table_digest::{RedbTableDigester, TableDigester};
use agent_memory_core::types::{MemoryItem, MemoryScope, Metadata};
use chrono::Utc;

fn item(key: &str) -> MemoryItem {
    MemoryItem {
        key: key.to_string(),
        content: format!("content of {key}"),
        metadata: Metadata {
            topic: "t".to_string(),
            related_topics: vec![],
            tags: vec!["spec41".to_string()],
            scope: MemoryScope::Topic("t".to_string()),
            timestamp: Utc::now(),
            importance: 0.5,
        },
    }
}

#[test]
fn table_digests_cover_every_table_and_detect_a_change() {
    let dir = tempfile::tempdir().unwrap();
    let store = RedbStore::open(dir.path()).unwrap();
    store.store_item(&item("a")).unwrap();
    store.store_item(&item("b")).unwrap();
    store.store_vector("a", &[1.0f32, 2.0, 3.0]).unwrap();
    drop(store); // redb holds an exclusive file lock while open
    let path = dir.path().join("agent-memory.redb");
    let dg = RedbTableDigester;
    let d1 = dg.digests(&path).expect("digests on a closed store file");
    let names: Vec<&str> = d1.keys().map(|s| s.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "archive",
            "archive_versions",
            "code_files",
            "entity",
            "entity_by_item",
            "global_keys",
            "items",
            "meta",
            "pending_vectors",
            "relation",
            "relation_by_entity",
            "shared_index",
            "tag_index",
            "topic_index",
            "usage",
            "vectors",
        ],
        "every schema table is covered"
    );
    assert_eq!(d1["items"].rows, 2);
    assert_eq!(d1["vectors"].rows, 1);
    assert_eq!(d1["items"].sha256.len(), 64);
    // Same file twice -> identical (deterministic ordering).
    assert_eq!(dg.digests(&path).unwrap(), d1);
    // A copy carries the same digests, then a change to the copy is detected.
    let copy = dir.path().join("copy.redb");
    std::fs::copy(&path, &copy).unwrap();
    let d2 = dg.digests(&copy).unwrap();
    assert_eq!(d1, d2, "a copy digests the same as its source");
    let store2 = RedbStore::open(dir.path()).unwrap();
    store2.store_item(&item("c")).unwrap();
    drop(store2);
    let d3 = dg.digests(&path).unwrap();
    assert_ne!(
        d1["items"], d3["items"],
        "one extra row changes items digest"
    );
    assert_eq!(
        d1["archive"], d3["archive"],
        "untouched tables keep their digest"
    );
}
