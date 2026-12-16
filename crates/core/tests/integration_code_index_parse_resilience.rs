//! Code-index resilience: a file that fails to parse keeps its previous facts, and an edit that
//! moves a symbol rewrites its `@ file:line` description.

use std::path::PathBuf;

fn tmp(sub: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "amem-code-index-parse-{sub}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(feature = "code-index")]
#[test]
fn an_unparseable_file_keeps_its_previous_facts() {
    use agent_memory_core::code_index::index_repo;
    use agent_memory_core::store::RedbStore;

    let repo = tmp("repo-parse");
    let store_dir = tmp("store-parse");
    std::fs::write(repo.join("lib.rs"), "pub fn alpha() {}\n").unwrap();
    let store = RedbStore::open(&store_dir).unwrap();
    index_repo(&store, &repo, "r").unwrap();
    let (ents, _rels) = store.dump_entity_graph().unwrap();
    assert!(
        ents.iter()
            .any(|e| e.entity_type == "CODE_SYMBOL" && e.description.contains("alpha")),
        "the first index must contain the symbol"
    );

    // Break the file (new bytes -> new sha, parse error).
    std::fs::write(repo.join("lib.rs"), "pub fn alpha( { broken\n").unwrap();
    index_repo(&store, &repo, "r").unwrap();
    let (ents_after, _) = store.dump_entity_graph().unwrap();
    assert!(
        ents_after
            .iter()
            .any(|e| e.entity_type == "CODE_SYMBOL" && e.description.contains("alpha")),
        "an unparseable file must keep its previous facts (F07a)"
    );
    let _ = std::fs::remove_dir_all(&repo);
    let _ = std::fs::remove_dir_all(&store_dir);
}

#[cfg(feature = "code-index")]
#[test]
fn a_changed_file_rewrites_its_symbol_descriptions() {
    use agent_memory_core::code_index::index_repo;
    use agent_memory_core::store::RedbStore;

    let repo = tmp("repo-line");
    let store_dir = tmp("store-line");
    std::fs::write(repo.join("lib.rs"), "pub fn beta() {}\n").unwrap();
    let store = RedbStore::open(&store_dir).unwrap();
    index_repo(&store, &repo, "r").unwrap();
    let (ents, _) = store.dump_entity_graph().unwrap();
    let before = ents
        .iter()
        .find(|e| e.description.contains("beta"))
        .map(|e| e.description.clone())
        .expect("beta present");

    // Move the symbol down by three lines (mtime changes, sha changes).
    std::fs::write(
        repo.join("lib.rs"),
        "// one\n// two\n// three\npub fn beta() {}\n",
    )
    .unwrap();
    index_repo(&store, &repo, "r").unwrap();
    let (ents2, _) = store.dump_entity_graph().unwrap();
    let after = ents2
        .iter()
        .find(|e| e.description.contains("beta"))
        .map(|e| e.description.clone())
        .expect("beta present after edit");
    assert_ne!(before, after, "F07b: the description must be rewritten");
    assert!(
        after.contains(":4"),
        "the new line number must be recorded: {after}"
    );
    let _ = std::fs::remove_dir_all(&repo);
    let _ = std::fs::remove_dir_all(&store_dir);
}
