//! spec-33 exit criteria (NEED-006 / NEED-007), on a tiny throwaway repo.
//!
//! Each test builds a two-file crate in a temp directory, indexes it into a fresh redb store, and
//! checks the claim the spec makes — not a paraphrase of it: files parsed, typed edges, the
//! incremental count, inbound edges surviving an edit, a deleted file leaving nothing behind, two
//! repos sharing a store without touching each other (F5), and no `ITEMS` row written for code (F7).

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

fn sample_files(repo: &Path) {
    write(
        repo,
        "crates/demo/src/lib.rs",
        "pub mod calc;\n\nuse crate::calc::add;\n\npub enum Op { Add, Sub }\n\npub fn run() {\n    let _ = add(1, 2);\n}\n",
    );
    write(
        repo,
        "crates/demo/src/calc.rs",
        "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\npub fn helper() {\n    let _ = add(1, 1);\n}\n\npub enum Mode { Fast, Slow }\n",
    );
}

fn sample_repo() -> (PathBuf, PathBuf) {
    let repo = tmp("repo");
    let store = tmp("store");
    sample_files(&repo);
    (repo, store)
}

fn index(store: &Path, repo: &Path, name: &str) -> IndexReport {
    let s = RedbStore::open(store).expect("open store");
    code_index::index_repo(&s, repo, name).expect("index")
}

#[test]
fn a_first_index_reports_files_defs_edges_and_every_edge_kind() {
    let (repo, store) = sample_repo();
    let r = index(&store, &repo, "demo");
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
    let first = index(&store, &repo, "demo");
    assert!(first.rows_written > 0);
    let second = index(&store, &repo, "demo");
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
    index(&store, &repo, "demo");
    // change only the body of `add` in calc.rs; `run()` in lib.rs still calls it
    write(
        &repo,
        "crates/demo/src/calc.rs",
        "pub fn add(a: i32, b: i32) -> i32 {\n    // edited body\n    a + b + 0\n}\n\npub fn helper() {\n    let _ = add(1, 1);\n}\n",
    );
    let r = index(&store, &repo, "demo");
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
fn deleting_a_file_removes_its_nodes_edges_and_its_facts_row() {
    let (repo, store) = sample_repo();
    index(&store, &repo, "demo");
    std::fs::remove_file(repo.join("crates/demo/src/calc.rs")).expect("rm");
    let r = index(&store, &repo, "demo");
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
    let left = s.code_files_for_repo("demo").expect("code_files");
    assert!(
        !left.contains_key("crates/demo/src/calc.rs"),
        "the deleted file's CODE_FILES row must be gone; left: {:?}",
        left.keys().collect::<Vec<_>>()
    );
    assert_eq!(left.len(), 1);
}

#[test]
fn two_repos_share_one_store_without_touching_each_other() {
    // F5: the same relative path in two repos must not collide, and indexing B must not delete A's rows.
    let store = tmp("store-shared");
    let a = tmp("repo-a");
    let b = tmp("repo-b");
    sample_files(&a);
    sample_files(&b);
    let ra = index(&store, &a, "repoa");
    let rb = index(&store, &b, "repob");
    assert_eq!(ra.files, 2);
    assert_eq!(rb.files, 2);

    {
        let s = RedbStore::open(&store).expect("open store");
        let (entities, _relations) = s.dump_entity_graph().expect("dump");
        let names: Vec<&str> = entities.iter().map(|e| e.name.as_str()).collect();
        assert!(
            names.iter().any(|n| n.starts_with("repoa:")),
            "repo A's entities must survive indexing repo B"
        );
        assert!(
            names.iter().any(|n| n.starts_with("repob:")),
            "repo B's entities must be present"
        );
        assert_eq!(s.code_files_for_repo("repoa").expect("a").len(), 2);
        assert_eq!(s.code_files_for_repo("repob").expect("b").len(), 2);
    }

    // re-indexing A alone keeps A's graph intact and B's untouched
    let again = index(&store, &a, "repoa");
    assert_eq!(again.reparsed, 0, "A is unchanged");
    assert!(again.skipped_write);
    let s2 = RedbStore::open(&store).expect("open store again");
    let (entities2, _) = s2.dump_entity_graph().expect("dump2");
    assert!(entities2.iter().any(|e| e.name.starts_with("repob:")));
}

#[test]
fn stored_states_carry_the_extractor_version() {
    // DEF-022: facts are cached by sha256; without the extractor version in the state a parser fix would
    // never reach a file that does not change again. A state written now carries the current version.
    let (repo, store) = sample_repo();
    index(&store, &repo, "demo");
    let s = RedbStore::open(&store).expect("open");
    let files = s.code_files_for_repo("demo").expect("code_files");
    assert!(!files.is_empty());
    for (path, st) in &files {
        assert_eq!(
            st.extractor,
            agent_memory_core::code_index::EXTRACTOR_VERSION,
            "state for {path} has extractor {}",
            st.extractor
        );
    }
}

#[test]
fn no_item_is_written_for_a_code_file() {
    // F7: a raw ITEMS row would bypass every index and the vector table, and a Global item could
    // surface in every topic's search.
    let (repo, store) = sample_repo();
    index(&store, &repo, "demo");
    let s = RedbStore::open(&store).expect("open store");
    let item = s
        .get_item("code/demo/crates/demo/src/calc.rs")
        .expect("get_item");
    assert!(
        item.is_none(),
        "no ITEMS row may be written for a code file; found {:?}",
        item.map(|i| i.key)
    );
}

#[test]
fn the_remote_round_trip_matches_the_local_index_and_sends_only_changed_files() {
    // F4: client (collect_updates) + server (apply_file_facts) must produce the same graph as the local
    // index_repo, and an unchanged tree must send nothing.
    let repo = tmp("repo-remote");
    sample_files(&repo);
    let store_remote = tmp("store-remote");
    let store_local = tmp("store-local");

    // cold: everything is new
    let (updates, deleted) =
        code_index::collect_updates(&repo, &Default::default()).expect("collect");
    assert_eq!(updates.len(), 2, "both files are new to the server");
    assert!(deleted.is_empty());
    let remote_report = {
        let s = RedbStore::open(&store_remote).expect("open remote store");
        code_index::apply_file_facts(&s, "demo", &updates, &deleted).expect("apply")
    };
    let local_report = {
        let s = RedbStore::open(&store_local).expect("open local store");
        code_index::index_repo(&s, &repo, "demo").expect("index")
    };
    assert_eq!(remote_report.files, local_report.files);
    assert_eq!(remote_report.defs, local_report.defs);
    assert_eq!(
        remote_report.edges, local_report.edges,
        "the remote path must build the same graph as the local one"
    );
    assert_eq!(remote_report.edge_kinds, local_report.edge_kinds);

    // warm: the server has both hashes -> the client sends nothing
    let known: std::collections::BTreeMap<String, String> = {
        let s = RedbStore::open(&store_remote).expect("open");
        s.code_files_for_repo("demo")
            .expect("files")
            .into_iter()
            .map(|(k, v)| (k, v.sha256))
            .collect()
    };
    let (updates2, deleted2) = code_index::collect_updates(&repo, &known).expect("collect2");
    assert!(
        updates2.is_empty() && deleted2.is_empty(),
        "nothing changed -> nothing sent"
    );

    // edit one file: exactly one update, and the inbound call survives
    write(
        &repo,
        "crates/demo/src/calc.rs",
        "pub fn add(a: i32, b: i32) -> i32 { a + b + 1 }\n\npub fn helper() { let _ = add(1, 1); }\n",
    );
    let (updates3, deleted3) = code_index::collect_updates(&repo, &known).expect("collect3");
    assert_eq!(updates3.len(), 1, "only calc.rs changed");
    assert_eq!(updates3[0].path, "crates/demo/src/calc.rs");
    assert!(deleted3.is_empty());
    let r3 = {
        let s = RedbStore::open(&store_remote).expect("open");
        code_index::apply_file_facts(&s, "demo", &updates3, &deleted3).expect("apply3")
    };
    assert_eq!(r3.reparsed, 1);
    {
        let s = RedbStore::open(&store_remote).expect("open");
        let (_e, rels) = s.dump_entity_graph().expect("dump");
        assert!(
            rels.iter()
                .any(|r| r.kind == "calls" && r.target.contains("calc::add")),
            "the inbound call must survive the remote edit"
        );
    }

    // delete a file: the path is reported deleted and its nodes go
    std::fs::remove_file(repo.join("crates/demo/src/calc.rs")).expect("rm");
    let (updates4, deleted4) = code_index::collect_updates(&repo, &known).expect("collect4");
    assert!(deleted4.contains(&"crates/demo/src/calc.rs".to_string()));
    assert!(updates4.is_empty());
    let r4 = {
        let s = RedbStore::open(&store_remote).expect("open");
        code_index::apply_file_facts(&s, "demo", &updates4, &deleted4).expect("apply4")
    };
    assert_eq!(r4.files, 1);
}

#[test]
fn a_module_file_owns_its_symbols_and_no_phantom_container_exists() {
    // Regression (2026-12-15): the extractor qualifies symbols with the module prefix (`calc::add`), so the
    // container lookup built `repo:path::calc` - a node that never exists - and every module file's contains
    // edges pointed from a phantom instead of from the file.
    let (repo, store) = sample_repo();
    index(&store, &repo, "demo");
    let s = RedbStore::open(&store).expect("open");
    let (entities, rels) = s.dump_entity_graph().expect("dump");
    let calc_file = "demo:crates/demo/src/calc.rs";
    let from_file: Vec<_> = rels
        .iter()
        .filter(|r| r.kind == "contains" && r.source == calc_file)
        .collect();
    assert!(
        from_file.iter().any(|r| r.target.ends_with("::calc::add")),
        "the file must contain its own symbols; got {:?}",
        from_file
            .iter()
            .map(|r| r.target.clone())
            .collect::<Vec<_>>()
    );
    let names: Vec<&str> = entities.iter().map(|e| e.name.as_str()).collect();
    let phantom = format!("{calc_file}::calc");
    assert!(
        !names.contains(&phantom.as_str()),
        "no phantom module node may exist under the file; entities: {names:?}"
    );
    // case_of points at the real enum entity (module-qualified), not the bare ident. Relation endpoints are
    // the NORMALISED keys while entity names keep their case, so compare on the normalised form.
    let keys: Vec<String> = entities
        .iter()
        .map(|e| agent_memory_core::entity_graph::graph_key(&e.name))
        .collect();
    let case_edges: Vec<_> = rels.iter().filter(|r| r.kind == "case_of").collect();
    assert!(!case_edges.is_empty());
    for e in &case_edges {
        assert!(
            keys.contains(&e.target),
            "case_of target {} is not an entity; entities: {names:?}",
            e.target
        );
    }
    assert!(
        case_edges
            .iter()
            .any(|r| r.target == format!("{calc_file}::calc::Mode")),
        "a module-level enum's variant must be case_of the module-qualified enum; got {:?}",
        case_edges
            .iter()
            .map(|r| (r.source.clone(), r.target.clone()))
            .collect::<Vec<_>>()
    );
}

#[test]
fn two_symbols_differing_only_by_case_are_two_entities() {
    // F11: Rust lets `struct Widget` and `fn widget` live side by side (type vs value namespace).
    // `normalise` lowercases both into one key; code identity must keep case (graph_key).
    let repo = tmp("repo-case");
    let store = tmp("store-case");
    write(&repo, "crates/demo/src/lib.rs", "pub mod gadgets;\n");
    write(
        &repo,
        "crates/demo/src/gadgets.rs",
        "pub struct Widget { pub n: i32 }\npub fn widget() -> Widget { Widget { n: 1 } }\n",
    );
    let s = RedbStore::open(&store).expect("open");
    let r = code_index::index_repo(&s, &repo, "demo").expect("index");
    assert_eq!(r.files, 2);
    let (entities, _rels) = s.dump_entity_graph().expect("dump");
    let names: Vec<&str> = entities.iter().map(|e| e.name.as_str()).collect();
    let ty = "demo:crates/demo/src/gadgets.rs::gadgets::Widget";
    let f = "demo:crates/demo/src/gadgets.rs::gadgets::widget";
    assert!(names.contains(&ty), "type entity missing: {names:?}");
    assert!(names.contains(&f), "fn entity missing: {names:?}");
    // the two must have distinct keys (the store key of the type, looked up through graph_key)
    let k_ty = agent_memory_core::entity_graph::graph_key(ty);
    let k_f = agent_memory_core::entity_graph::graph_key(f);
    assert_ne!(
        k_ty, k_f,
        "case-only symbols must not collide in the graph key"
    );
}

#[test]
fn mentions_for_links_a_corpus_entity_to_the_symbol_whose_tail_it_names() {
    use agent_memory_core::entity_graph::EntityRecord;
    let corpus = vec![EntityRecord {
        name: "Ollama".to_string(),
        entity_type: "TOOL".to_string(),
        items: vec!["workspace/decisions/ollama".to_string()],
        ..Default::default()
    }];
    let syms = vec![EntityRecord {
        name: "demo:src/lib.rs::ollama".to_string(),
        entity_type: "CODE_SYMBOL".to_string(),
        ..Default::default()
    }];
    let edges = code_index::mentions_for(&corpus, &syms);
    assert_eq!(edges.len(), 1, "expected one mentions edge; got {edges:?}");
    assert_eq!(edges[0].source, "ollama");
    assert_eq!(edges[0].target, "demo:src/lib.rs::ollama");
    assert_eq!(edges[0].kind, "mentions");
    assert_eq!(
        edges[0].items,
        vec!["workspace/decisions/ollama".to_string()]
    );
}

#[test]
fn a_method_call_does_not_resolve_to_a_free_function_and_path_calls_do() {
    // A method call `v.join()` must not resolve to the free `fn join` of another module, while a PATH call
    // `util::join()` and an associated call `S::new()` both resolve. The `v.join()` probe sits in its own
    // function so the negative assertion cannot be satisfied by the legitimate free call.
    let repo = tmp("repo-methods");
    let store = tmp("store-methods");
    write(
        &repo,
        "crates/demo/src/lib.rs",
        "pub mod util;\n\npub struct S;\n\nimpl S {\n    pub fn new() -> S { S }\n    pub fn ping(&self) {}\n    pub fn run(&self) { self.ping(); }\n}\n\npub fn go() {\n    let s = S::new();\n    s.run();\n    let _ = util::join();\n}\n\npub fn method_join() {\n    let v: Vec<i32> = vec![];\n    let _ = v.join();\n}\n",
    );
    write(
        &repo,
        "crates/demo/src/util.rs",
        "pub fn join() -> i32 {\n    1\n}\n",
    );
    let s = RedbStore::open(&store).expect("open");
    code_index::index_repo(&s, &repo, "demo").expect("index");
    let (_entities, rels) = s.dump_entity_graph().expect("dump");
    let calls: Vec<(String, String)> = rels
        .iter()
        .filter(|r| r.kind == "calls")
        .map(|r| (r.source.clone(), r.target.clone()))
        .collect();
    let file = "demo:crates/demo/src/lib.rs";
    let join_node = "demo:crates/demo/src/util.rs::util::join";
    assert!(
        calls
            .iter()
            .any(|(s, t)| s == &format!("{file}::go") && t == join_node),
        "the free call `util::join()` must resolve; calls: {calls:?}"
    );
    // the negative: the method call `v.join()` must NOT reach the free fn join
    assert!(
        !calls
            .iter()
            .any(|(s, t)| s.ends_with("::method_join") && t == join_node),
        "a method call `v.join()` must not resolve to the free fn join; calls: {calls:?}"
    );
    // a PATH call to an associated function must resolve to the method in its impl
    assert!(
        calls
            .iter()
            .any(|(s, t)| s.ends_with("::go") && t.ends_with("::S::new")),
        "`S::new()` must resolve to impl S's `new` (not dropped, not a free fn); calls: {calls:?}"
    );
    // a same-file method call `self.ping()` resolves
    assert!(
        calls
            .iter()
            .any(|(s, t)| s.ends_with("::S::run") && t.ends_with("::S::ping")),
        "a same-file method call `self.ping()` must resolve; calls: {calls:?}"
    );
}

#[test]
fn a_state_written_before_the_extractor_field_still_reads_back() {
    // bincode is positional: adding `extractor` made every 5-field state undecodable, the reader's
    // `if let Ok` dropped them silently, and the rows they owned were orphaned (2026-12-16). The V1
    // fallback reads such a state with extractor = 0 (which forces the next index to reparse the file);
    // the current encoding is JSON so a future field reads back with #[serde(default)].
    #[derive(serde::Serialize)]
    struct V1 {
        sha256: String,
        item_key: String,
        facts: agent_memory_core::code_index::FileFacts,
        entity_keys: Vec<String>,
        relation_ids: Vec<String>,
    }
    let v1 = V1 {
        sha256: "sha".to_string(),
        item_key: "code/demo/src/lib.rs".to_string(),
        facts: Default::default(),
        entity_keys: vec!["k".to_string()],
        relation_ids: vec!["r".to_string()],
    };
    let bytes = bincode::serialize(&v1).expect("bincode");
    let st = agent_memory_core::code_index::decode_code_file_state(&bytes).expect("V1 reads back");
    assert_eq!(st.extractor, 0, "a pre-extractor state carries version 0");
    assert_eq!(st.sha256, "sha");

    let cur = agent_memory_core::code_index::CodeFileState {
        sha256: "sha2".to_string(),
        item_key: "code/demo/src/lib.rs".to_string(),
        facts: Default::default(),
        entity_keys: vec![],
        relation_ids: vec![],
        extractor: agent_memory_core::code_index::EXTRACTOR_VERSION,
    };
    let json = agent_memory_core::code_index::encode_code_file_state(&cur).expect("encode");
    let back =
        agent_memory_core::code_index::decode_code_file_state(&json).expect("json reads back");
    assert_eq!(
        back.extractor,
        agent_memory_core::code_index::EXTRACTOR_VERSION
    );
    assert_eq!(back.sha256, "sha2");

    assert!(
        agent_memory_core::code_index::decode_code_file_state(b"not a state").is_err(),
        "an undecodable state must be an ERROR, never a silent skip"
    );
}

#[test]
fn purge_removes_one_repo_and_leaves_the_other_alone() {
    let repo_a = tmp("repo-purge-a");
    let repo_b = tmp("repo-purge-b");
    let store = tmp("store-purge");
    write(
        &repo_a,
        "crates/demo/src/lib.rs",
        "pub fn aaa() -> i32 {\n    1\n}\n",
    );
    write(
        &repo_b,
        "crates/demo/src/lib.rs",
        "pub fn bbb() -> i32 {\n    2\n}\n",
    );
    let s = RedbStore::open(&store).expect("open");
    code_index::index_repo(&s, &repo_a, "alpha").expect("a");
    code_index::index_repo(&s, &repo_b, "beta").expect("b");
    let removed = s.purge_code_repo("alpha").expect("purge");
    assert!(
        removed >= 4,
        "entities + relations + state removed, got {removed}"
    );
    let (entities, rels) = s.dump_entity_graph().expect("dump");
    assert!(
        !entities.iter().any(|e| e.name.starts_with("alpha:")),
        "alpha entities gone: {:?}",
        entities.iter().map(|e| &e.name).collect::<Vec<_>>()
    );
    assert!(
        !rels
            .iter()
            .any(|r| r.source.starts_with("alpha:") || r.target.starts_with("alpha:"))
    );
    assert!(
        entities.iter().any(|e| e.name.starts_with("beta:")),
        "beta must be untouched"
    );
    assert!(s.code_files_for_repo("alpha").expect("files").is_empty());
    assert_eq!(s.code_files_for_repo("beta").expect("files").len(), 1);
}

#[test]
fn a_corpus_graph_load_keeps_the_code_graph_and_rebuilds_the_mentions_bridge() {
    // DEF-024: replace_entity_graph used to clear ENTITY and RELATION outright, so an
    // `amem entity-graph load` deleted the code graph and the mentions bridge.
    let (repo, store) = sample_repo();
    let s = RedbStore::open(&store).expect("open");
    code_index::index_repo(&s, &repo, "demo").expect("index");
    let (before_e, before_r) = s.dump_entity_graph().expect("dump");
    let code_entities_before = before_e
        .iter()
        .filter(|e| e.entity_type.starts_with("CODE_"))
        .count();
    assert!(code_entities_before > 0);

    let corpus = vec![agent_memory_core::entity_graph::EntityRecord {
        name: "add".to_string(),
        entity_type: "TOOL".to_string(),
        items: vec!["workspace/decisions/add".to_string()],
        ..Default::default()
    }];
    s.replace_entity_graph(&corpus, &[])
        .expect("replace corpus");

    let (after_e, after_r) = s.dump_entity_graph().expect("dump");
    let code_entities_after = after_e
        .iter()
        .filter(|e| e.entity_type.starts_with("CODE_"))
        .count();
    assert_eq!(
        code_entities_before, code_entities_after,
        "the corpus load must not remove the code entities"
    );
    assert!(
        after_e
            .iter()
            .any(|e| e.name == "add" && e.entity_type == "TOOL")
    );
    let code_relations = after_r
        .iter()
        .filter(|r| {
            matches!(
                r.kind.as_str(),
                "contains" | "calls" | "imports" | "case_of"
            )
        })
        .count();
    let code_relations_before = before_r
        .iter()
        .filter(|r| {
            matches!(
                r.kind.as_str(),
                "contains" | "calls" | "imports" | "case_of"
            )
        })
        .count();
    assert_eq!(
        code_relations, code_relations_before,
        "code relations survive the load"
    );
    // the bridge is rebuilt against the corpus graph that just loaded
    assert!(
        after_r
            .iter()
            .any(|r| r.kind == "mentions" && r.source == "add"),
        "mentions edge for the loaded entity: {:?}",
        after_r
            .iter()
            .filter(|r| r.kind == "mentions")
            .map(|r| (&r.source, &r.target))
            .collect::<Vec<_>>()
    );

    // a second load with an empty corpus removes the corpus entity and its mentions edge, nothing else
    s.replace_entity_graph(&[], &[]).expect("replace empty");
    let (final_e, final_r) = s.dump_entity_graph().expect("dump");
    assert_eq!(
        final_e
            .iter()
            .filter(|e| e.entity_type.starts_with("CODE_"))
            .count(),
        code_entities_before,
        "code entities still there"
    );
    assert!(
        !final_r.iter().any(|r| r.kind == "mentions"),
        "no mentions left for a removed entity"
    );
}

#[test]
fn the_local_index_path_rebuilds_the_mentions_bridge() {
    // Re-review item 6: `amem index --data-dir` has no memory layer, so it rebuilds the bridge itself.
    let (repo, store) = sample_repo();
    let s = RedbStore::open(&store).expect("open");
    let corpus = vec![agent_memory_core::entity_graph::EntityRecord {
        name: "helper".to_string(),
        entity_type: "TOOL".to_string(),
        ..Default::default()
    }];
    s.replace_entity_graph(&corpus, &[]).expect("corpus");
    code_index::index_repo(&s, &repo, "demo").expect("index");
    let n = s.rebuild_mentions().expect("rebuild");
    assert!(n >= 1, "at least the helper symbol matched, got {n}");
    let (_e, rels) = s.dump_entity_graph().expect("dump");
    assert!(
        rels.iter()
            .any(|r| r.kind == "mentions" && r.target.ends_with("::helper")),
        "mentions edge helper -> symbol: {:?}",
        rels.iter()
            .filter(|r| r.kind == "mentions")
            .map(|r| (&r.source, &r.target))
            .collect::<Vec<_>>()
    );
    // and with the corpus gone the stale edge goes too
    s.replace_entity_graph(&[], &[]).expect("empty corpus");
    let (_e, rels) = s.dump_entity_graph().expect("dump");
    assert!(!rels.iter().any(|r| r.kind == "mentions"));
}

#[test]
fn the_integrity_check_finds_a_relation_whose_endpoint_is_not_an_entity() {
    // OPS-020: nothing in the store checked that relation endpoints exist. A planted `mentions` edge to
    // a ghost source must show up, and an indexed repo must report none.
    let (repo, store) = sample_repo();
    let s = RedbStore::open(&store).expect("open");
    code_index::index_repo(&s, &repo, "demo").expect("index");
    assert!(
        s.dangling_relations().expect("check").is_empty(),
        "a fresh index is consistent"
    );
    s.replace_mentions(&[agent_memory_core::entity_graph::RelationRecord {
        source: "ghost-entity".to_string(),
        target: "demo:crates/demo/src/lib.rs::calc::add".to_string(),
        description: "mentions".to_string(),
        kind: "mentions".to_string(),
        strength: 1.0,
        items: vec![],
    }])
    .expect("plant");
    let d = s.dangling_relations().expect("check");
    assert_eq!(d.len(), 1, "the planted edge dangles: {d:?}");
    assert_eq!(d[0].0, "mentions");
    assert_eq!(d[0].1, "ghost-entity");
    s.replace_mentions(&[]).expect("clear");
    assert!(s.dangling_relations().expect("check").is_empty());
}

#[test]
fn a_case_of_edge_is_only_written_when_its_enum_entity_exists() {
    // OPS-020 on orki-ng found 3 dangling `case_of` edges: an enum declared inside a function body has no
    // entity (fn-local items are not symbols) but its variants produced a case site. The edge must not be
    // written at all.
    let repo = tmp("repo-local-enum");
    let store = tmp("store-local-enum");
    write(
        &repo,
        "crates/demo/src/lib.rs",
        "pub fn f() -> i32 {\n    enum Inner { A, B }\n    let _ = Inner::A;\n    1\n}\n",
    );
    let s = RedbStore::open(&store).expect("open");
    code_index::index_repo(&s, &repo, "demo").expect("index");
    let (_e, rels) = s.dump_entity_graph().expect("dump");
    assert!(
        !rels.iter().any(|r| r.kind == "case_of"),
        "no case_of edge may point at the missing enum entity: {:?}",
        rels.iter()
            .filter(|r| r.kind == "case_of")
            .map(|r| (&r.source, &r.target))
            .collect::<Vec<_>>()
    );
    assert!(
        s.dangling_relations().expect("check").is_empty(),
        "the index stays consistent"
    );
}

#[test]
fn an_update_from_another_extractor_version_is_refused_and_writes_nothing() {
    // DEF-025: a client older than the server used to be able to downgrade a file's facts — they were
    // stored labelled with the SERVER's version, so no later run saw the mismatch and the file was never
    // reparsed. The payload is now refused (and nothing is written) unless the versions are equal.
    let repo = tmp("repo-version");
    sample_files(&repo);
    let store = tmp("store-version");
    let s = RedbStore::open(&store).expect("open");
    let (mut updates, deleted) =
        code_index::collect_updates(&repo, &Default::default()).expect("collect");
    assert!(!updates.is_empty());
    let current = agent_memory_core::code_index::EXTRACTOR_VERSION;

    // older client (and a client that predates the field: serde default 0)
    for stale in [current.saturating_sub(1), 0] {
        for up in updates.iter_mut() {
            up.extractor_version = stale;
        }
        let err = code_index::apply_file_facts(&s, "demo", &updates, &deleted)
            .expect_err("an older extractor version must be refused");
        assert!(
            err.to_string().contains("extractor version"),
            "the refusal names the version: {err}"
        );
        assert!(
            s.code_files_for_repo("demo").expect("files").is_empty(),
            "nothing was written for extractor version {stale}"
        );
    }
    // a newer client is refused too (the server would label newer facts with its own, older version)
    for up in updates.iter_mut() {
        up.extractor_version = current + 1;
    }
    assert!(
        code_index::apply_file_facts(&s, "demo", &updates, &deleted).is_err(),
        "a newer extractor version must be refused"
    );
    assert!(s.code_files_for_repo("demo").expect("files").is_empty());

    // the same version is accepted (control: the rule must not refuse the normal path)
    for up in updates.iter_mut() {
        up.extractor_version = current;
    }
    let report = code_index::apply_file_facts(&s, "demo", &updates, &deleted).expect("apply");
    assert!(
        report.files > 0,
        "the current client is accepted: {report:?}"
    );
    let files = s.code_files_for_repo("demo").expect("files");
    assert!(
        files.values().all(|st| st.extractor == current),
        "stored states carry the client's version"
    );
}

/// O5 + O6 (Opus full-codebase review 2026-12-16): an empty remote update whose client tree digest
/// matches the stored one returns before any decode ("remote-digest-hit"); a wrong digest does not
/// short-circuit; and on an edit only the changed file's state row is rewritten.
#[test]
fn o5_digest_hit_short_circuits_and_o6_only_changed_states_are_written() {
    let repo = tmp("repo-o5");
    sample_files(&repo);
    let store = tmp("store-o5");
    let (updates, deleted) =
        code_index::collect_updates(&repo, &Default::default()).expect("collect");
    let r1 = {
        let s = RedbStore::open(&store).expect("open");
        code_index::apply_file_facts(&s, "demo", &updates, &deleted).expect("apply")
    };
    assert_eq!(r1.states_written, 2, "cold apply writes both state rows");

    let known: std::collections::BTreeMap<String, String> = {
        let s = RedbStore::open(&store).expect("open");
        s.code_files_for_repo("demo")
            .expect("files")
            .into_iter()
            .map(|(k, v)| (k, v.sha256))
            .collect()
    };
    let digest = code_index::tree_digest(&known, code_index::EXTRACTOR_VERSION);

    let r2 = {
        let s = RedbStore::open(&store).expect("open");
        code_index::apply_file_facts_digest(&s, "demo", &[], &[], Some(&digest)).expect("apply2")
    };
    assert!(r2.skipped_write, "digest hit is a skipped write");
    assert_eq!(r2.source, "remote-digest-hit");
    assert_eq!(r2.states_written, 0);

    let r3 = {
        let s = RedbStore::open(&store).expect("open");
        code_index::apply_file_facts_digest(&s, "demo", &[], &[], Some("bogus")).expect("apply3")
    };
    assert_ne!(
        r3.source, "remote-digest-hit",
        "a wrong digest must take the normal path (control)"
    );

    write(
        &repo,
        "crates/demo/src/calc.rs",
        "pub fn add(a: i32, b: i32) -> i32 { a + b + 1 }\n\npub fn helper() { let _ = add(1, 1); }\n",
    );
    let (u3, d3) = code_index::collect_updates(&repo, &known).expect("collect3");
    assert_eq!(u3.len(), 1, "only calc.rs changed");
    let r4 = {
        let s = RedbStore::open(&store).expect("open");
        code_index::apply_file_facts(&s, "demo", &u3, &d3).expect("apply4")
    };
    assert_eq!(
        r4.states_written, 1,
        "O6: only the changed file's state row is rewritten"
    );
    let _ = std::fs::remove_dir_all(&repo);
    let _ = std::fs::remove_dir_all(&store);
}
