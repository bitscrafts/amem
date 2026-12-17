//! DEF-032e: compare-and-swap on `metadata.timestamp`.
//!
//! Consolidation rewrites items from a snapshot taken at the start of the pass. Without a CAS a
//! concurrent `store_insight` between snapshot and write is silently overwritten. These tests pin
//! the store primitive: a rewrite is refused when the live timestamp differs, lands when it is
//! equal (the control — equality is not a false refusal), and an archive is refused the same way.

use agent_memory_core::store::RedbStore;
use agent_memory_core::types::{MemoryItem, MemoryScope, Metadata};
use chrono::{DateTime, TimeZone, Utc};

fn ts(secs: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(secs, 0)
        .single()
        .expect("valid timestamp")
}

fn item(key: &str, content: &str, at: DateTime<Utc>) -> MemoryItem {
    MemoryItem {
        key: key.to_string(),
        content: content.to_string(),
        metadata: Metadata {
            topic: "t".to_string(),
            related_topics: vec![],
            tags: vec![],
            scope: MemoryScope::Topic("t".to_string()),
            timestamp: at,
            importance: 0.5,
        },
    }
}

#[test]
fn cas_refuses_rewrite_when_live_item_changed_and_keeps_the_fresh_body() {
    let tmp = tempfile::tempdir().unwrap();
    let store = RedbStore::open(tmp.path()).unwrap();
    let original = item("k", "snapshot body", ts(1_000));
    store.store_item(&original).unwrap();
    let snapshot = store.get_item("k").unwrap().unwrap();

    // Concurrent writer between snapshot and the consolidation rewrite.
    let fresh = item("k", "fresh concurrent body", ts(2_000));
    store.store_item(&fresh).unwrap();

    let mut stale_rewrite = snapshot.clone();
    stale_rewrite.content = "rewritten from stale snapshot".to_string();
    let written = store
        .store_item_if_timestamp(&stale_rewrite, snapshot.metadata.timestamp)
        .unwrap();
    assert!(!written, "a stale snapshot must be refused");
    let live = store.get_item("k").unwrap().unwrap();
    assert_eq!(
        live.content, "fresh concurrent body",
        "fresh update must survive"
    );
    assert_eq!(live.metadata.timestamp, ts(2_000));
}

#[test]
fn cas_writes_when_timestamp_equals_the_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let store = RedbStore::open(tmp.path()).unwrap();
    let original = item("k", "v1", ts(1_000));
    store.store_item(&original).unwrap();
    let mut updated = original.clone();
    updated.content = "v2".to_string();
    updated.metadata.importance = 0.9;
    let written = store
        .store_item_if_timestamp(&updated, original.metadata.timestamp)
        .unwrap();
    assert!(written, "equal timestamp is not a false refusal");
    let live = store.get_item("k").unwrap().unwrap();
    assert_eq!(live.content, "v2");
    assert_eq!(
        live.metadata.timestamp,
        ts(1_000),
        "CAS rewrite keeps the timestamp"
    );
    assert!((live.metadata.importance - 0.9).abs() < 1e-6);
}

#[test]
fn cas_refuses_a_key_that_no_longer_exists() {
    let tmp = tempfile::tempdir().unwrap();
    let store = RedbStore::open(tmp.path()).unwrap();
    let ghost = item("ghost", "must not be created", ts(1_000));
    let written = store
        .store_item_if_timestamp(&ghost, ghost.metadata.timestamp)
        .unwrap();
    assert!(!written, "a snapshot must not resurrect an absent key");
    assert!(store.get_item("ghost").unwrap().is_none());
}

#[test]
fn archive_cas_refuses_when_changed_and_archives_when_equal() {
    let tmp = tempfile::tempdir().unwrap();
    let store = RedbStore::open(tmp.path()).unwrap();
    let original = item("k", "v1", ts(1_000));
    store.store_item(&original).unwrap();
    let live = item("k", "fresh v2", ts(3_000));
    store.store_item(&live).unwrap();

    let archived = store.archive_item_if_timestamp("k", ts(1_000)).unwrap();
    assert!(!archived, "stale decay/archive decision must be refused");
    assert_eq!(store.get_item("k").unwrap().unwrap().content, "fresh v2");

    let archived = store.archive_item_if_timestamp("k", ts(3_000)).unwrap();
    assert!(archived, "matching timestamp archive lands");
    assert!(store.get_item("k").unwrap().is_none());
    let (archived_item, _archived_at) = store.get_archived("k").unwrap().expect("archived body");
    assert_eq!(archived_item.content, "fresh v2");
}
