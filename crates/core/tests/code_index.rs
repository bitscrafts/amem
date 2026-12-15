//! spec-33 exit criteria (NEED-006 / NEED-007), on a tiny throwaway repo.
//!
//! Each test builds a two-file crate in a temp directory, indexes it into a fresh redb store, and
//! checks the claim the spec makes — not a paraphrase of it: files parsed, typed edges, the
//! incremental count, inbound edges surviving an edit, and a deleted file leaving nothing behind.

#![cfg(feature = "entity-graph")]

use std::path::{Path, PathBuf};

use agent_memory_core::code_index::{self, IndexReport};
use agent_memory_core::store::RedbStore;

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "amem-codeidx-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("create tmp");
    dir
}

fn write(root: &Path, rel: &str, body: &str) {
    let p = root.join(rel);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).expect("mkdir");
    }
    std::fs::write(&p, body).expect("write");
}

fn sample_repo() -> (PathBuf, PathBuf) {
    let repo = tmp("repo");
    let store = tmp("store");
    write(
        &repo,
        "crates/demo/src/lib.rs",
        "pub mod calc;\n\nuse crate::calc::add;\n\npub enum Op { Add, Sub }\n\npub fn run() {\n    let _ = add(1, 2);\n}\n",
    );
    write(
        &repo,
        "crates/demo/src/calc.rs",
        "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\npub fn helper() {\n    let _ = add(1, 1);\n}\n",
    );
    (repo, store)
}

fn index(store: &Path, repo: &Path) -> IndexReport {
    let s = RedbStore::open(store).expect("open store");
    code_index::index_repo(&s, repo, "demo").expect("index")
}

#[test]
fn a_first_index_reports_files_defs_edges_and_every_edge_kind() {
    let (repo, store) = sample_repo();
    let r = index(&store, &repo);
    assert_eq!(r.files, 2, "two source files");
    assert_eq!(r.reparsed, 2, "both parsed on a cold index");
    assert!(
        r.defs >= 5,
        "run, add, helper, Op, and the module items: {}",
        r.defs
    );
    let kinds: Vec<&str> = r.edge_kinds.keys().map(String::as_str).collect();
    for k in ["contains", "calls", "imports", "case_of"] {
        assert!(kinds.contains(&k), "edge kind {k} missing; got {kinds:?}");
    }
    assert!(
        r.edge_kinds.get("calls").copied().unwrap_or(0) >= 1,
        "the call add(1, 2) from run() must resolve: {:?}",
        r.edge_kinds
    );
    assert!(
        r.edge_kinds.get("case_of").copied().unwrap_or(0) >= 2,
        "the two variants of Op are case_of it: {:?}",
        r.edge_kinds
    );
}

#[test]
fn a_second_index_parses_nothing_and_writes_nothing() {
    let (repo, store) = sample_repo();
    let first = index(&store, &repo);
    assert!(first.rows_written > 0);
    let second = index(&store, &repo);
    assert_eq!(second.reparsed, 0, "nothing changed: nothing reparsed");
    assert_eq!(second.reused, 2);
    assert!(
        second.skipped_write,
        "the store must not be rewritten for an identical graph"
    );
    assert_eq!(second.rows_written, 0);
    assert_eq!(second.edges, first.edges, "the graph is the same graph");
}

#[test]
fn editing_one_file_reparses_only_it_and_inbound_edges_survive() {
    let (repo, store) = sample_repo();
    index(&store, &repo);
    // change only the body of `add` in calc.rs; `run()` in lib.rs still calls it
    write(
        &repo,
        "crates/demo/src/calc.rs",
        "pub fn add(a: i32, b: i32) -> i32 {\n    // edited body\n    a + b + 0\n}\n\npub fn helper() {\n    let _ = add(1, 1);\n}\n",
    );
    let r = index(&store, &repo);
    assert_eq!(
        r.reparsed, 1,
        "only the edited file is reparsed; got {}",
        r.reparsed
    );
    assert_eq!(r.reused, 1);

    let s = RedbStore::open(&store).expect("open store");
    let (_entities, relations) = s.dump_entity_graph().expect("dump");
    let calls: Vec<_> = relations
        .iter()
        .filter(|r| r.kind == "calls" && r.target.ends_with("::calc::add"))
        .collect();
    assert!(
        !calls.is_empty(),
        "the call from lib.rs (untouched file) to calc::add must survive the edit"
    );
    assert!(
        calls.iter().any(|r| r.source.contains("lib.rs")),
        "expected the cross-file caller from lib.rs; got {:?}",
        calls.iter().map(|r| r.source.clone()).collect::<Vec<_>>()
    );
}

#[test]
fn deleting_a_file_removes_its_nodes_and_its_edges() {
    let (repo, store) = sample_repo();
    index(&store, &repo);
    std::fs::remove_file(repo.join("crates/demo/src/calc.rs")).expect("rm");
    let r = index(&store, &repo);
    assert_eq!(r.files, 1);
    let s = RedbStore::open(&store).expect("open store");
    let (entities, relations) = s.dump_entity_graph().expect("dump");
    assert!(
        !entities.iter().any(|e| e.name.contains("calc.rs")),
        "entities of the deleted file must be gone"
    );
    assert!(
        !relations
            .iter()
            .any(|r| r.target.contains("calc.rs") || r.source.contains("calc.rs")),
        "no relation may point at the deleted file"
    );
}

#[test]
fn the_file_item_carries_its_skeleton() {
    let (repo, store) = sample_repo();
    index(&store, &repo);
    let s = RedbStore::open(&store).expect("open store");
    let item = s
        .get_item("code/demo/crates/demo/src/calc.rs")
        .expect("get item")
        .expect("the file item exists");
    assert!(
        item.content.contains("calc::add") && item.content.contains("calc::helper"),
        "the skeleton must name the file's items; got {:?}",
        item.content
    );
}
