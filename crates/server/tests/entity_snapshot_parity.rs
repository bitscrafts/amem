//! spec-34 acceptance: the in-memory entity-graph snapshot equals the store's dump, and a reload
//! swaps it.
//!
//! The parity half is the gate the Opus review asked for (Q7 #1): the snapshot must answer exactly
//! what the table dump answered, checked through the same pure functions the routes call. The
//! reload half is the control — without it, a test that never reloads would pass against a stale
//! snapshot forever.

#![cfg(all(feature = "entity-graph", feature = "llm", feature = "code-index"))]

use std::path::{Path, PathBuf};

use agent_memory_core::AgentMemory;
use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::entity_graph::GraphBuilder;
use agent_memory_core::entity_graph_nav::{ScopeMode, node_view, shortest_path, topics};
use agent_memory_core::entity_reader::{ReaderConfig, context_for_query};
use agent_memory_core::store::RedbStore;

fn fresh_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("_tmp")
        .join("entity_snapshot_parity")
        .join(name);
    if dir.exists() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    std::fs::create_dir_all(&dir).expect("create tmp dir");
    dir
}

fn config_for(data_dir: PathBuf) -> MemoryConfig {
    MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: false,
    }
}

fn seed_two(
    dir: &Path,
) -> (
    Vec<agent_memory_core::entity_graph::EntityRecord>,
    Vec<agent_memory_core::entity_graph::RelationRecord>,
) {
    let store = RedbStore::open(dir).expect("open");
    let mut b = GraphBuilder::new();
    b.add_item(
        "item/pi",
        &[
            ("Pi".into(), "TOOL".into(), "an agent CLI tool".into()),
            ("Ollama".into(), "TOOL".into(), "the LLM provider".into()),
        ],
        &[("Pi".into(), "Ollama".into(), "pi uses ollama".into(), 0.9)],
    );
    let (entities, relations, _stats) = b.finish();
    store
        .replace_entity_graph(&entities, &relations)
        .expect("seed");
    (entities, relations)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn snapshot_answers_the_same_as_the_dump_after_boot() {
    let dir = fresh_dir("parity");
    let (entities, relations) = seed_two(&dir);
    let memory = AgentMemory::new(config_for(dir.clone()), Box::new(MockEmbedder::new(8)))
        .await
        .expect("AgentMemory::new");
    assert!(!entities.is_empty(), "the seed produced entities");

    // node_view through the service (which reads the snapshot) vs through the dump
    let via_service = memory
        .entity_graph_node("Pi", 1, 10)
        .await
        .expect("node")
        .expect("Pi exists");
    let via_dump = node_view("Pi", &entities, &relations, 1, 10).expect("dump node");
    assert_eq!(
        serde_json::to_value(&via_service).unwrap(),
        serde_json::to_value(&via_dump).unwrap(),
        "node_view must not depend on whether the graph came from memory or a dump"
    );

    // topics
    assert_eq!(
        serde_json::to_value(memory.entity_graph_topics().await.expect("topics")).unwrap(),
        serde_json::to_value(topics(&entities)).unwrap()
    );

    // path
    let p = memory
        .entity_graph_path("Pi", "Ollama", 3, 10_000)
        .await
        .expect("path");
    let q = shortest_path("Pi", "Ollama", &entities, &relations, 3, 10_000);
    assert_eq!(
        serde_json::to_value(&p).unwrap(),
        serde_json::to_value(&q).unwrap()
    );

    // graph-context
    let ctx = memory
        .entity_graph_context("pi ollama provider", 5, "", ScopeMode::All)
        .await
        .expect("context");
    let direct = context_for_query(
        "pi ollama provider",
        &entities,
        &relations,
        ReaderConfig {
            max_entities: 5,
            ..Default::default()
        },
    );
    assert_eq!(
        ctx.render(),
        direct.render(),
        "the injected context must be identical"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reload_swaps_the_snapshot_to_the_new_graph() {
    let dir = fresh_dir("reload");
    let _ = seed_two(&dir);
    let memory = AgentMemory::new(config_for(dir.clone()), Box::new(MockEmbedder::new(8)))
        .await
        .expect("AgentMemory::new");
    assert!(
        memory
            .entity_graph_node("Zeta", 1, 5)
            .await
            .expect("node")
            .is_none(),
        "Zeta is not in the graph yet"
    );

    // write a NEW graph through the service's own store handle, as an in-process load does
    let mut b = GraphBuilder::new();
    b.add_item(
        "item/z",
        &[("Zeta".into(), "CONCEPT".into(), "added after boot".into())],
        &[],
    );
    let (entities, relations, _stats) = b.finish();
    memory
        .store()
        .replace_entity_graph(&entities, &relations)
        .expect("rewrite");

    // before the reload the snapshot still holds the old graph — this is the control
    assert!(
        memory
            .entity_graph_node("Zeta", 1, 5)
            .await
            .expect("node")
            .is_none(),
        "the snapshot must not see a store write until it is reloaded"
    );

    let n = memory.reload_entity_graph().expect("reload");
    assert_eq!(n, entities.len());
    let view = memory
        .entity_graph_node("Zeta", 1, 5)
        .await
        .expect("node")
        .expect("Zeta after reload");
    assert_eq!(view.name, "Zeta");
}

#[test]
fn an_empty_snapshot_is_not_an_error() {
    let s = agent_memory_core::entity_snapshot::EntityGraphSnapshot::empty();
    assert!(s.is_empty());
    assert_eq!(s.len(), 0);
    assert!(s.entity("anything").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn code_rows_do_not_leak_into_the_corpus_readers() {
    // F8: indexing a repo into the same ENTITY/RELATION tables must not change what the hook's
    // corpus readers see (graph-context, topics, graph-lane). Navigation (node/path) does see it.
    let dir = fresh_dir("corpus-isolation");
    seed_two(&dir);
    let repo = dir.join("code-repo");
    std::fs::create_dir_all(repo.join("src")).expect("mkdir");
    std::fs::write(
        repo.join("src/lib.rs"),
        "pub struct Widget {\n    pub n: i32,\n}\n\npub fn build_widget() -> Widget {\n    Widget { n: 1 }\n}\n",
    )
    .expect("write");
    {
        let store = RedbStore::open(&dir).expect("open");
        let report =
            agent_memory_core::code_index::index_repo(&store, &repo, "demo").expect("index");
        assert!(
            report.files == 1 && report.defs >= 1,
            "code indexed: {report:?}"
        );
    }

    let memory = AgentMemory::new(config_for(dir.clone()), Box::new(MockEmbedder::new(8)))
        .await
        .expect("AgentMemory::new");

    // topics: only the corpus topic, never "code"
    let tops = memory.entity_graph_topics().await.expect("topics");
    let names: Vec<&str> = tops.iter().map(|t| t.topic.as_str()).collect();
    assert!(
        !names.contains(&"code"),
        "a code topic must not appear in the corpus topics: {names:?}"
    );

    // graph-context: a query naming the code symbol returns no CODE_* entity
    let ctx = memory
        .entity_graph_context("build widget", 5, "", ScopeMode::All)
        .await
        .expect("context");
    let rendered = ctx.render();
    assert!(
        !rendered.contains("demo:"),
        "no code entity may be injected by the corpus reader: {rendered}"
    );

    // navigation still reaches the code node (the "graph in the graph" surface)
    let view = memory
        .entity_graph_node("demo:src/lib.rs::build_widget", 1, 5)
        .await
        .expect("node");
    assert!(view.is_some(), "the code node must be addressable by name");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mentions_bridge_links_a_corpus_entity_to_the_code_symbol_it_names() {
    // NEED-010: a corpus entity that names a code symbol gets a `mentions` edge to it, so a walk from the
    // symbol reaches the decisions; the corpus readers (graph-context/topics/lane) still read `related` only.
    let dir = fresh_dir("mentions");
    seed_two(&dir); // corpus entities: Pi, Ollama
    let memory = AgentMemory::new(config_for(dir.clone()), Box::new(MockEmbedder::new(8)))
        .await
        .expect("AgentMemory::new");

    let facts = agent_memory_core::code_index::parse_rust(
        "src/lib.rs",
        "pub fn ollama() -> i32 {\n    3\n}\n",
    );
    let update = agent_memory_core::code_index::FileFactsUpdate {
        path: "src/lib.rs".to_string(),
        sha256: "sha-ollama".to_string(),
        facts,
        extractor_version: agent_memory_core::code_index::EXTRACTOR_VERSION,
    };
    memory
        .code_index_apply("demo", vec![update], Vec::new(), None)
        .await
        .expect("code_index_apply");

    let node = memory
        .entity_graph_node("Ollama", 2, 20)
        .await
        .expect("node")
        .expect("Ollama exists");
    let mentions: Vec<_> = node
        .neighbours
        .iter()
        .filter(|e| e.direction == "out" && e.description == "mentions")
        .collect();
    assert!(
        mentions
            .iter()
            .any(|e| e.other == "demo:src/lib.rs::ollama"),
        "expected a mentions edge Ollama -> demo:src/lib.rs::ollama; got {:?}",
        node.neighbours
            .iter()
            .map(|e| (e.direction, e.other.clone(), e.description.clone()))
            .collect::<Vec<_>>()
    );

    // the corpus reader is unchanged: no `code` topic appears
    let tops = memory.entity_graph_topics().await.expect("topics");
    let names: Vec<&str> = tops.iter().map(|t| t.topic.as_str()).collect();
    assert!(!names.contains(&"code"), "topics: {names:?}");
}
