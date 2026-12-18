use agent_memory_core::store::RedbStore;
use agent_memory_core::types::{MemoryItem, MemoryScope, Metadata};
use chrono::Utc;

fn meta() -> Metadata { Metadata{topic:"t".into(),related_topics:vec![],tags:vec![],scope:MemoryScope::Topic("t".into()),timestamp:Utc::now(),importance:0.5} }

#[test]
fn probe() {
    let dir = std::env::temp_dir().join(format!("amem-compact-probe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = RedbStore::open(&dir).unwrap();
    for i in 0..100usize {
        let item = MemoryItem{key:format!("k/{i}"), content: format!("item {i} {}", "lorem ipsum ".repeat(700)), metadata: meta()};
        store.store_item(&item).unwrap();
    }
    for i in 0..90usize { store.hard_delete_item(&format!("k/{i}")).unwrap(); }
    drop(store);
    let real = dir.join("agent-memory.redb");
    let before = std::fs::metadata(&real).unwrap().len();
    let store = RedbStore::open(&dir).unwrap();
    let out = store.compact_file().unwrap();
    eprintln!("compact outcome={out:?} pre_drop_before={before}");
    drop(store);
    let after = std::fs::metadata(&real).unwrap().len();
    eprintln!("real before={before} after={after} shrunk={}", after < before);
}
