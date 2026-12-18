//! spec-42 (DEF-054b): offline store rebuild copies every table and the digest gate proves it.

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::store::RedbStore;
use agent_memory_core::store::rebuild::{
    IntegrityGate, PerTableDigestGate, RedbRebuilder, StoreRefactoring,
};
use agent_memory_core::store::table_digest::{RedbTableDigester, TableDigester};
use agent_memory_core::types::{MemoryScope, Metadata};
use chrono::Utc;
use std::path::Path;

/// Seeds items, vectors, tag/topic indexes, archive and archive_versions through the real store.
async fn seed(dir: &Path) {
    let cfg = MemoryConfig {
        data_dir: dir.to_path_buf(),
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: false,
    };
    let mem = AgentMemory::new(cfg, Box::new(MockEmbedder::new(8)))
        .await
        .expect("memory");
    for i in 0..5 {
        mem.store_insight(
            &format!("workspace/notes/k{i}"),
            &format!("note number {i} about rebuild tables"),
            Metadata {
                topic: "workspace".to_string(),
                related_topics: vec![],
                tags: vec!["rebuild".to_string(), format!("tag{i}")],
                scope: MemoryScope::Topic("workspace".to_string()),
                timestamp: Utc::now(),
                importance: 0.5,
            },
        )
        .await
        .expect("store insight");
    }
    mem.flush().await.expect("flush");
    drop(mem);
    let store = RedbStore::open(dir).expect("open store");
    store
        .archive_item("workspace/notes/k0")
        .expect("archive k0");
    drop(store);
}

fn rb(batch: usize) -> RedbRebuilder {
    RedbRebuilder { batch_rows: batch }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rebuild_copies_every_table_and_the_digest_gate_matches() {
    let src_dir = tempfile::tempdir().unwrap();
    let dst_dir = tempfile::tempdir().unwrap();
    seed(src_dir.path()).await;
    let src = src_dir.path().join("agent-memory.redb");
    let dst = dst_dir.path().join("agent-memory.redb");
    // batch_rows = 2 across 5+ items proves the batch boundary drops nothing.
    let report = rb(2)
        .rebuild(&src, &dst, &PerTableDigestGate)
        .expect("rebuild");
    assert!(report.total_rows >= 6, "{report:?}");
    assert!(!report.tables.is_empty());
    // Gate equality (also checked inside rebuild) and full digest equality.
    let dg = RedbTableDigester;
    let s = dg.digests(&src).unwrap();
    let d = dg.digests(&dst).unwrap();
    assert_eq!(s, d, "every table must digest identically in src and dst");
    assert_eq!(
        s["items"].rows, 4,
        "one of five was archived: {:?}",
        s["items"]
    );
    assert!(s["vectors"].rows >= 4, "{:?}", s["vectors"]);
    assert!(
        s["tag_index"].rows >= 4,
        "tag index copied: {:?}",
        s["tag_index"]
    );
    assert!(s["archive"].rows >= 1, "archive copied: {:?}", s["archive"]);
    // The rebuilt file is a real store: open it and read the data back.
    let reopened = RedbStore::open(dst_dir.path()).expect("open rebuilt store");
    let got = reopened
        .get_item("workspace/notes/k1")
        .expect("get item")
        .expect("item present in rebuilt store");
    assert_eq!(got.content, "note number 1 about rebuild tables");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_table_refused_and_named_before_destination_is_created() {
    let src_dir = tempfile::tempdir().unwrap();
    let dst_dir = tempfile::tempdir().unwrap();
    seed(src_dir.path()).await;
    let src = src_dir.path().join("agent-memory.redb");
    {
        let db = redb::Database::open(&src).unwrap();
        let def: redb::TableDefinition<&str, &[u8]> = redb::TableDefinition::new("zzz");
        let wt = db.begin_write().unwrap();
        {
            let mut t = wt.open_table(def).unwrap();
            t.insert("k", b"v".as_slice()).unwrap();
        }
        wt.commit().unwrap();
    }
    let dst = dst_dir.path().join("rebuilt.redb");
    let err = rb(10).rebuild(&src, &dst, &PerTableDigestGate).unwrap_err();
    assert!(
        err.contains("zzz"),
        "error must name the unknown table: {err}"
    );
    assert!(!dst.exists(), "destination must not be created on refusal");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn locked_source_is_refused() {
    let src_dir = tempfile::tempdir().unwrap();
    let dst_dir = tempfile::tempdir().unwrap();
    seed(src_dir.path()).await;
    let src = src_dir.path().join("agent-memory.redb");
    let _live = RedbStore::open(src_dir.path()).expect("live handle holds the lock");
    let dst = dst_dir.path().join("rebuilt.redb");
    let err = rb(10).rebuild(&src, &dst, &PerTableDigestGate).unwrap_err();
    assert!(
        err.to_lowercase().contains("lock") || err.to_lowercase().contains("already open"),
        "error must name the lock: {err}"
    );
    assert!(!dst.exists(), "destination must not be created on refusal");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn digest_gate_falsifies_a_tampered_destination() {
    let src_dir = tempfile::tempdir().unwrap();
    let dst_dir = tempfile::tempdir().unwrap();
    seed(src_dir.path()).await;
    let src = src_dir.path().join("agent-memory.redb");
    let dst = dst_dir.path().join("rebuilt.redb");
    rb(10)
        .rebuild(&src, &dst, &PerTableDigestGate)
        .expect("rebuild");
    // Tamper one row in the destination: the gate must fail naming the table.
    {
        let db = redb::Database::open(&dst).unwrap();
        let def: redb::TableDefinition<&str, &[u8]> = redb::TableDefinition::new("items");
        let wt = db.begin_write().unwrap();
        {
            let mut t = wt.open_table(def).unwrap();
            let _ = t.remove("workspace/notes/k1").unwrap();
        }
        wt.commit().unwrap();
    }
    let err = PerTableDigestGate.check(&src, &dst).unwrap_err();
    assert!(
        err.contains("items"),
        "gate names the differing table: {err}"
    );
}
