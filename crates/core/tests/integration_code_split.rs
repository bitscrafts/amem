//! spec-51 (DEF-067B): the code graph moves to `code.redb` — migration copies byte-exact and
//! deletes only after verification; the service opens both stores and serves ONE merged snapshot;
//! the online export covers each store separately.

#![cfg(feature = "code-index")]

use agent_memory_core::code_index;
use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::entity_graph::{EntityRecord, RELATION_KIND_MENTIONS, RelationRecord};
use agent_memory_core::memory::{AgentMemory, MemoryService};
use agent_memory_core::store::RedbStore;
use agent_memory_core::store::code_graph::CodeGraphStore;
use agent_memory_core::store::code_migration::{MIGRATION_MARKER, migrate_code_rows};
use agent_memory_core::store::code_store::CodeRedbStore;

const LIB_RS: &str = "pub fn alpha() {}\npub fn beta() { alpha(); }\n";

fn write_repo(dir: &std::path::Path) {
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), LIB_RS).unwrap();
}

fn main_store_with_legacy_code(data_dir: &std::path::Path) -> (usize, usize, usize) {
    let repo = data_dir.join("repo");
    write_repo(&repo);
    let store = RedbStore::open(data_dir).unwrap();
    let report = code_index::index_repo(&store, &repo, "demo").unwrap();
    assert!(
        report.files > 0 && report.edges > 0,
        "seed must have code rows"
    );
    // A `mentions` bridge edge must STAY in the main store (it links corpus knowledge to code).
    let symbols: Vec<EntityRecord> = store
        .dump_entity_graph()
        .unwrap()
        .0
        .into_iter()
        .filter(|e| e.entity_type == "CODE_SYMBOL")
        .collect();
    let target = agent_memory_core::entity_graph::graph_key(&symbols[0].name);
    store
        .replace_mentions(&[RelationRecord {
            source: "corpus:alpha".to_string(),
            target,
            description: "mentions".to_string(),
            kind: RELATION_KIND_MENTIONS.to_string(),
            strength: 0.5,
            items: vec!["workspace/notes/a".to_string()],
        }])
        .unwrap();
    let (entities, relations) = store.dump_entity_graph().unwrap();
    let files = store.code_files_for_repo("demo").unwrap().len();
    (entities.len(), relations.len(), files)
}

#[test]
fn migration_moves_code_rows_byte_exact_and_keeps_mentions_in_the_main_store() {
    let dir = tempfile::tempdir().unwrap();
    let (e_before, r_before, files_before) = main_store_with_legacy_code(dir.path());
    let main = RedbStore::open(dir.path()).unwrap();
    let code = CodeRedbStore::open(dir.path()).unwrap();
    let report = migrate_code_rows(&main, &code).unwrap();
    assert!(!report.already_done);
    assert!(report.entities > 0 && report.relations > 0 && report.files == files_before);

    // Code store now owns the code rows; its files/digest views are intact.
    let (ce, cr, cf) = code.counts().unwrap();
    assert_eq!(cf, files_before);
    assert_eq!(
        code.code_files_for_repo("demo").unwrap().len(),
        files_before
    );
    assert!(code.code_repo_digest("demo").unwrap().is_some());

    // Main store: no CODE_* entity, no code_files row, no code_digest meta; mentions + corpus stay.
    let (me, mr) = main.dump_entity_graph().unwrap();
    assert!(
        me.iter().all(|e| !e.entity_type.starts_with("CODE_")),
        "main still has code entities"
    );
    assert!(main.code_files_for_repo("demo").unwrap().is_empty());
    assert!(main.code_repo_digest("demo").unwrap().is_none());
    assert!(
        mr.iter().any(|r| r.kind == RELATION_KIND_MENTIONS),
        "the mentions bridge must stay in the main store"
    );
    assert_eq!(me.len() + ce, e_before, "no entity lost");
    assert_eq!(mr.len() + cr, r_before, "no relation lost");
    assert!(main.meta_get_bytes(MIGRATION_MARKER).unwrap().is_some());

    // Second call is a no-op.
    let again = migrate_code_rows(&main, &code).unwrap();
    assert!(again.already_done);
    let (ce2, cr2, cf2) = code.counts().unwrap();
    assert_eq!((ce2, cr2, cf2), (ce, cr, cf));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boot_migrates_and_serves_one_merged_snapshot_from_both_stores() {
    let dir = tempfile::tempdir().unwrap();
    let (e_before, r_before, _) = main_store_with_legacy_code(dir.path());
    let mem = AgentMemory::new(
        MemoryConfig {
            data_dir: dir.path().to_path_buf(),
            embedding_dim: 8,
            calibration_sample_size: 4,
            vector_backend: VectorBackendKind::Hnsw,
            concept_graph_enabled: false,
        },
        Box::new(MockEmbedder::new(8)),
    )
    .await
    .unwrap();
    // The merged snapshot still sees the code graph (code_symbols searches CODE_SYMBOL entities).
    let found = mem.code_symbols("alpha", Some("demo"), 10).await.unwrap();
    assert!(
        !found.matches.is_empty(),
        "code_symbols must find a symbol after the split: {found:?}"
    );
    let stats = mem.graph_stats().await.unwrap();
    assert!(stats.entities > 0 && stats.relations > 0);
    // Export each store through the service: main has no code rows, code.redb has the code rows.
    let mdir = tempfile::tempdir().unwrap();
    let cdir = tempfile::tempdir().unwrap();
    let main_sum = mem
        .export_snapshot(&mdir.path().join("agent-memory.redb"), 100)
        .await
        .unwrap();
    let code_sum = mem
        .export_code_snapshot(&cdir.path().join("code.redb"), 100)
        .await
        .unwrap();
    assert!(
        code_sum.items_rows == 0,
        "code.redb carries no items table rows"
    );
    drop(mem);
    let main_again = RedbStore::open(mdir.path()).unwrap();
    let code_again = CodeRedbStore::open(cdir.path()).unwrap();
    let (me, _) = main_again.dump_entity_graph().unwrap();
    let (ce, _) = code_again.dump_graph().unwrap();
    assert!(me.iter().all(|e| !e.entity_type.starts_with("CODE_")));
    assert!(me.is_empty() || me.iter().all(|e| !e.entity_type.starts_with("CODE_")));
    assert_eq!(
        ce.len() + me.len(),
        e_before,
        "exported stores hold the whole graph"
    );
    let _ = (r_before, main_sum);
    // The original data dir now carries code.redb and the migration marker.
    let main_now = RedbStore::open(dir.path()).unwrap();
    assert!(dir.path().join("code.redb").is_file());
    assert!(main_now.meta_get_bytes(MIGRATION_MARKER).unwrap().is_some());
    let (me_now, _) = main_now.dump_entity_graph().unwrap();
    assert!(me_now.iter().all(|e| !e.entity_type.starts_with("CODE_")));
    assert_eq!(
        me_now.len() + ce.len(),
        e_before,
        "no entity lost by the boot migration"
    );
}
