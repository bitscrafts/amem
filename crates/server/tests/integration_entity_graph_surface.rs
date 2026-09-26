//! spec-12 R3 acceptance: the entity-graph route (T3.1-T3.4) and the
//! ranking-untouched control (T4.1).
//!
//! Compiled only with `entity-graph,llm` (see this crate's Cargo.toml
//! `required-features` on this test target) — `graph_context::graph_context`
//! and `Command::EntityGraph` only exist under `entity-graph`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::entity_graph::GraphBuilder;
use agent_memory_core::store::RedbStore;
use agent_memory_core::types::{MemoryScope, Metadata};
use agent_memory_core::{AgentMemory, MemoryService};
use agent_memory_server::routes::build_router;
use agent_memory_server::state::AppState;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

/// `_tmp/` subdirectory under this crate — never system `/tmp` (this
/// workspace's standing testing rule).
fn fresh_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("_tmp")
        .join("entity_graph_surface")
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
        concept_graph_enabled: true,
    }
}

fn meta() -> Metadata {
    Metadata {
        topic: "workspace".to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic("workspace".to_string()),
        timestamp: chrono::Utc::now(),
        importance: 0.5,
    }
}

/// Seed `dir`'s graph tables with two related entities, via the raw
/// `RedbStore` BEFORE `AgentMemory` ever opens it — the graph is a derived
/// view `AgentMemory` never writes to, so nothing else needs to run first.
fn seed_graph(dir: &Path) {
    let store = RedbStore::open(dir).expect("open store to seed graph");
    let mut b = GraphBuilder::new();
    b.add_item(
        "item/pi",
        &[
            ("Pi".into(), "TOOL".into(), "an agent CLI tool".into()),
            (
                "Ollama".into(),
                "TOOL".into(),
                "the LLM provider pi uses".into(),
            ),
        ],
        &[(
            "Pi".into(),
            "Ollama".into(),
            "pi uses ollama as its provider".into(),
            0.9,
        )],
    );
    let (entities, relations, _stats) = b.finish();
    store
        .replace_entity_graph(&entities, &relations)
        .expect("seed graph");
}

async fn make_state(dir: PathBuf, entity_graph_enabled: bool) -> AppState {
    let memory: Arc<dyn MemoryService> = Arc::new(
        AgentMemory::new(config_for(dir), Box::new(MockEmbedder::new(8)))
            .await
            .expect("AgentMemory::new"),
    );
    AppState {
        memory,
        bearer_token: None,
        entity_graph_enabled,
    }
}

async fn body_json(resp: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// T3.1: flag off, graph loaded -> 404 naming the flag, not an empty 200
/// (which would be indistinguishable from "graph loaded but matched
/// nothing").
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn graph_context_route_refuses_when_the_flag_is_off() {
    let dir = fresh_dir("flag-off");
    seed_graph(&dir);
    let router = build_router(make_state(dir, false).await);

    let req = Request::builder()
        .method("GET")
        .uri("/v1/memory/workspace/graph-context?q=pi")
        .body(Body::empty())
        .unwrap();
    let resp = router.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let body = body_json(resp).await;
    assert!(
        body.to_string().contains("AGENT_MEMORY_ENTITY_GRAPH"),
        "the 404 body must name the flag: {body}"
    );
}

/// T3.2: flag on, fixture graph seeded -> 200 with a real entity (name,
/// type, description) and at least one relation between two returned
/// entities.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn graph_context_route_returns_context_when_enabled() {
    let dir = fresh_dir("flag-on");
    seed_graph(&dir);
    let router = build_router(make_state(dir, true).await);

    let req = Request::builder()
        .method("GET")
        .uri("/v1/memory/workspace/graph-context?q=pi")
        .body(Body::empty())
        .unwrap();
    let resp = router.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_json(resp).await;
    assert_eq!(body["graph"], "ok");

    let entities = body["entities"].as_array().expect("entities array");
    assert!(!entities.is_empty(), "Pi must be returned: {body}");
    let pi = entities
        .iter()
        .find(|e| e["name"] == "Pi")
        .expect("Pi entity present");
    assert_eq!(pi["type"], "TOOL");
    assert!(!pi["description"].as_str().unwrap_or("").is_empty());

    let relations = body["relations"].as_array().expect("relations array");
    assert!(
        !relations.is_empty(),
        "Pi -> Ollama must be returned: {body}"
    );
}

/// T3.3: flag on, NO entities in the store -> 200 with `"graph":"empty"`
/// and zero entities, never fabricated context.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn graph_context_route_reports_an_empty_graph_rather_than_fabricating() {
    let dir = fresh_dir("flag-on-empty");
    // Deliberately no `seed_graph` call: the graph tables are empty.
    let router = build_router(make_state(dir, true).await);

    let req = Request::builder()
        .method("GET")
        .uri("/v1/memory/workspace/graph-context?q=anything")
        .body(Body::empty())
        .unwrap();
    let resp = router.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_json(resp).await;
    assert_eq!(body["graph"], "empty");
    assert_eq!(body["entities"].as_array().unwrap().len(), 0);
}

/// T3.4: loading the same cache twice yields identical counts, equal to the
/// read-back from the tables — a loader that appends instead of replacing
/// would double the counts on the second load.
#[test]
fn entity_graph_load_is_idempotent_and_readable() {
    let dir = fresh_dir("idempotent-load");
    let store = RedbStore::open(&dir).expect("open store");
    let mut b = GraphBuilder::new();
    b.add_item(
        "item/x",
        &[("X".into(), "TOOL".into(), "x tool".into())],
        &[],
    );
    let (entities, relations, _stats) = b.finish();

    let first = store
        .replace_entity_graph(&entities, &relations)
        .expect("first load");
    let second = store
        .replace_entity_graph(&entities, &relations)
        .expect("second load");
    assert_eq!(
        first, second,
        "loading the same cache twice must yield identical counts"
    );

    let readback = store.entity_graph_counts().expect("read back");
    assert_eq!(readback, second);
}

/// T4.1: the entity-graph flag must not change `search`'s ranking. Same
/// live store, same `Arc<dyn MemoryService>`, two `AppState`s differing
/// only in `entity_graph_enabled` — the search response must be
/// byte-identical either way, proving the new surface is not quietly
/// entering the ranking path.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_reader_does_not_change_ranking() {
    let dir = fresh_dir("ranking-unchanged");
    seed_graph(&dir);

    let memory: Arc<dyn MemoryService> = Arc::new(
        AgentMemory::new(config_for(dir), Box::new(MockEmbedder::new(8)))
            .await
            .expect("AgentMemory::new"),
    );
    memory
        .store_insight("item/pi", "pi orchestrates agents via ollama", meta())
        .await
        .expect("store item");

    let router_on = build_router(AppState {
        memory: memory.clone(),
        bearer_token: None,
        entity_graph_enabled: true,
    });
    let req_on = Request::builder()
        .method("GET")
        .uri("/v1/memory/workspace/search?q=pi&k=5")
        .body(Body::empty())
        .unwrap();
    let resp_on = router_on.oneshot(req_on).await.unwrap();
    assert!(resp_on.status().is_success());
    let bytes_on = axum::body::to_bytes(resp_on.into_body(), usize::MAX)
        .await
        .unwrap();

    let router_off = build_router(AppState {
        memory,
        bearer_token: None,
        entity_graph_enabled: false,
    });
    let req_off = Request::builder()
        .method("GET")
        .uri("/v1/memory/workspace/search?q=pi&k=5")
        .body(Body::empty())
        .unwrap();
    let resp_off = router_off.oneshot(req_off).await.unwrap();
    assert!(resp_off.status().is_success());
    let bytes_off = axum::body::to_bytes(resp_off.into_body(), usize::MAX)
        .await
        .unwrap();

    assert_eq!(
        bytes_on, bytes_off,
        "search results must be byte-identical regardless of the entity-graph flag"
    );
}
