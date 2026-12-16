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

// ---- DEF-003: `:topic` is applied, not just accepted -----------------------------------------------------------------
//
// The seeded graph writes its items under `item/…`, so `item` is the topic that touches every entity and `workspace` is
// a topic that touches none. That pair is the whole test: a filter that cannot fail proves nothing.

/// `scope=topic` returns only entities carrying an item under the topic, and says how many it kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scope_topic_keeps_the_entities_under_the_topic() {
    let dir = fresh_dir("def003-scope-topic");
    seed_graph(&dir);
    let router = build_router(make_state(dir, true).await);

    let req = Request::builder()
        .method("GET")
        .uri("/v1/memory/item/graph-context?q=pi&scope=topic")
        .body(Body::empty())
        .unwrap();
    let resp = router.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_json(resp).await;

    assert_eq!(
        body["scope"], "topic",
        "the answer must declare the scope it applied: {body}"
    );
    assert_eq!(body["topic"], "item");
    assert_eq!(
        body["entities_in_scope"], 2,
        "Pi and Ollama both carry item/… : {body}"
    );
    assert_eq!(body["entities_total"], 2);
    let entities = body["entities"].as_array().unwrap();
    assert!(
        !entities.is_empty(),
        "the topics' entities must survive the filter: {body}"
    );
    for e in entities {
        let name = e["name"].as_str().unwrap_or_default();
        assert!(
            name == "Pi" || name == "Ollama",
            "unexpected entity {name}: {body}"
        );
    }
}

/// The near-miss: a topic that touches nothing answers 200 with zero entities — not a 404, and not the whole graph.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_topic_that_touches_nothing_answers_empty_rather_than_everything() {
    let dir = fresh_dir("def003-scope-empty");
    seed_graph(&dir);
    let router = build_router(make_state(dir, true).await);

    let req = Request::builder()
        .method("GET")
        .uri("/v1/memory/workspace/graph-context?q=pi&scope=topic")
        .body(Body::empty())
        .unwrap();
    let resp = router.oneshot(req).await.unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "an empty scope is an answer, not an error"
    );
    let body = body_json(resp).await;
    assert_eq!(body["entities_in_scope"], 0);
    assert_eq!(body["entities_total"], 2);
    assert_eq!(
        body["entities"].as_array().unwrap().len(),
        0,
        "scope=topic must NOT fall back to the whole graph: {body}"
    );
}

/// The default mode keeps every entity (the injection hook's recall) and still reports the topic.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_default_scope_keeps_the_recall_and_declares_the_topic() {
    let dir = fresh_dir("def003-scope-default");
    seed_graph(&dir);
    let router = build_router(make_state(dir, true).await);

    let req = Request::builder()
        .method("GET")
        .uri("/v1/memory/workspace/graph-context?q=pi")
        .body(Body::empty())
        .unwrap();
    let resp = router.oneshot(req).await.unwrap();
    let body = body_json(resp).await;
    assert_eq!(body["scope"], "all");
    assert_eq!(body["topic"], "workspace");
    assert!(
        !body["entities"].as_array().unwrap().is_empty(),
        "the default must not narrow the hook's context: {body}"
    );
}

/// A scope value nobody honours is refused, not silently defaulted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_scope_value_is_a_bad_request() {
    let dir = fresh_dir("def003-scope-bogus");
    seed_graph(&dir);
    let router = build_router(make_state(dir, true).await);

    let req = Request::builder()
        .method("GET")
        .uri("/v1/memory/item/graph-context?q=pi&scope=everything")
        .body(Body::empty())
        .unwrap();
    let resp = router.oneshot(req).await.unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "a caller who typed a scope we do not implement must be told"
    );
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

/// spec-33 (F4): the ingestion routes. A client sends facts, the server builds the graph, stores the
/// hashes, and answers the next `files` query with them — so a second run sends nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn code_index_routes_accept_facts_and_report_files() {
    use agent_memory_core::code_index::parse_rust;
    let dir = fresh_dir("code-facts");
    seed_graph(&dir);
    let router = build_router(make_state(dir, true).await);

    let facts = parse_rust("src/lib.rs", "pub fn a() { b(); }\npub fn b() {}\n");
    let body = serde_json::json!({
        "updates": [{
            "path": "src/lib.rs",
            "sha256": "sha-a",
            "facts": facts,
            // DEF-025: the payload carries the extractor version the facts were produced by.
            "extractor_version": agent_memory_core::code_index::EXTRACTOR_VERSION
        }],
        "deleted": []
    });
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/code/demo/facts")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "POST facts accepted");
    let report = body_json(resp).await;
    assert_eq!(report["files"], 1);
    assert!(
        report["edges"].as_u64().unwrap_or(0) >= 1,
        "contains edge built: {report}"
    );

    // the next GET must list the stored hash for the repo
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/code/demo/files")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let files = body_json(resp).await;
    assert_eq!(
        files["files"]["src/lib.rs"], "sha-a",
        "stored hash is served: {files}"
    );

    // a repo name that would forge another repo's keys is refused
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/code/bad%2Fname/files")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "slash in repo name is refused"
    );

    // the code node is addressable through the navigation route after the ingestion
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/graph/node/demo%3Asrc%2Flib.rs%3A%3Aa")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "the ingested code node is navigable"
    );

    // DELETE /v1/code/:repo is the repair path: every code row the repo owns goes, and the node that was
    // navigable a moment ago is gone
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/v1/code/demo")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "purge answers 200");
    let purged = body_json(resp).await;
    assert!(
        purged["rows_removed"].as_u64().unwrap_or(0) >= 3,
        "purge reports what it removed: {purged}"
    );
    let resp = router
        .oneshot(
            Request::builder()
                .uri("/v1/graph/node/demo%3Asrc%2Flib.rs%3A%3Aa")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::NOT_FOUND,
        "the purged code node is gone from navigation"
    );
}

/// OPS-022 / DEF-004: `GET /v1/graph/stats` reports the graph size and the coverage split (knowledge vs
/// telemetry). A `workspace/activity/...` item is telemetry and is not counted as knowledge coverage.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn graph_stats_reports_the_coverage_split() {
    let dir = fresh_dir("stats");
    seed_graph(&dir);
    let router = build_router(make_state(dir, true).await);
    for (key, body) in [
        (
            "workspace/activity/ledger/20261216/audit-probe",
            "telemetry row",
        ),
        ("workspace/decisions/audit-probe", "a knowledge decision"),
    ] {
        let req = Request::builder()
            .method("POST")
            .uri("/v1/memory/workspace/insights")
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::json!({
                    "key": key,
                    "content": body,
                    "scope": {"type": "global"}
                })
                .to_string(),
            ))
            .unwrap();
        let resp = router.clone().oneshot(req).await.unwrap();
        assert!(resp.status().is_success(), "store {key}");
    }
    let req = Request::builder()
        .method("GET")
        .uri("/v1/graph/stats")
        .body(Body::empty())
        .unwrap();
    let resp = router.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let stats = body_json(resp).await;
    assert_eq!(stats["entities"], 2, "{stats}");
    assert_eq!(stats["relations"], 1, "{stats}");
    assert_eq!(stats["entities_with_items"], 2, "{stats}");
    assert_eq!(
        stats["items_covered"], 1,
        "item/pi is the only covered item: {stats}"
    );
    assert_eq!(stats["live_items"], 2, "{stats}");
    assert_eq!(
        stats["knowledge_items"], 1,
        "the telemetry row is not knowledge: {stats}"
    );
    assert_eq!(stats["telemetry_items"], 1, "{stats}");
}
