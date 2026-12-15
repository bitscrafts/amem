//! Navigation routes over the entity graph (spec-31): a node by name, a path, the topics.
//!
//! These tests exist because the spec's acceptance is *not* "the route answered 200". Three answer shapes are the whole
//! contract, and each one has a near-miss that a careless implementation collapses:
//!
//! | request | answer | the near-miss that must NOT happen |
//! |---|---|---|
//! | a node that does not exist | **404** | returning 200 with an empty node hides a typo as a fact |
//! | a node that exists with no edges | **200**, empty neighbourhood | returning 404 conflates "unknown" with "isolated" |
//! | two unconnected entities | **200**, `found:false` | 404 makes a normal answer look like an error |
//! | a search stopped by its work cap | **200**, `truncated:true` | reporting `found:false` turns a cap into a lie |

use std::path::PathBuf;
use std::sync::Arc;

use agent_memory_core::{
    AgentMemory, MemoryService,
    config::{MemoryConfig, VectorBackendKind},
    embedder::MockEmbedder,
    entity_graph::{EntityRecord, RelationRecord},
};
use agent_memory_server::routes::build_router;
use agent_memory_server::state::AppState;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

fn workspace_tmp(subdir: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("_tmp")
        .join(subdir)
}

fn ent(name: &str, items: &[&str]) -> EntityRecord {
    EntityRecord {
        name: name.to_string(),
        entity_type: "concept".to_string(),
        description: format!("{name} is a thing"),
        item_degree: items.len() as u32,
        items: items.iter().map(|s| s.to_string()).collect(),
        relation_degree: 0,
    }
}

fn rel(a: &str, b: &str, strength: f64) -> RelationRecord {
    RelationRecord {
        source: a.to_string(),
        target: b.to_string(),
        description: format!("{a} relates to {b}"),
        kind: "related".to_string(),
        strength,
        items: vec![format!("workspace/{a}")],
    }
}

/// A store with a small, known graph: a path amem → redb → /projects/amem, plus an isolated node.
///
/// The graph is written through the REAL write path (`RedbStore::replace_entity_graph`, the same call `amem
/// entity-graph load` makes) and then the store handle is dropped, because redb admits one handle per file — the same
/// sequence `crates/core/tests/deferred_boot.rs` uses.
async fn router_with_graph(tag: &str) -> axum::Router {
    let dir = workspace_tmp(tag);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create data dir");

    let entities = vec![
        ent("amem", &["workspace/decisions/amem"]),
        ent("redb", &["amem/findings/redb"]),
        ent("/projects/amem", &["workspace/decisions/amem"]),
        ent("lonely", &["misc/only"]),
    ];
    let relations = vec![rel("amem", "/projects/amem", 0.9), rel("redb", "amem", 0.4)];
    {
        let store =
            agent_memory_core::store::RedbStore::open(&dir).expect("open the store to seed it");
        store
            .replace_entity_graph(&entities, &relations)
            .expect("seed the graph");
    } // handle dropped here: redb admits one

    let config = MemoryConfig {
        data_dir: dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: false,
    };
    let memory = AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .expect("construct memory");

    // The routes reach the graph through the trait object, so the test must too — asserting against the inherent
    // method would pass while the bridge returned `Unsupported`.
    let _: &dyn MemoryService = &memory;
    let state = AppState {
        memory: Arc::new(memory),
        bearer_token: None,
        entity_graph_enabled: true,
    };
    build_router(state)
}

async fn get(router: &axum::Router, uri: &str) -> (StatusCode, serde_json::Value) {
    let req = Request::builder().uri(uri).body(Body::empty()).unwrap();
    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_node_is_addressable_and_its_edges_name_the_far_end() {
    let router = router_with_graph("g31-node").await;
    let (status, body) = get(&router, "/v1/graph/node/amem").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["name"], "amem");
    let neighbours = body["neighbours"].as_array().expect("neighbours array");
    assert_eq!(neighbours.len(), 2, "two edges touch amem: {body}");
    // strongest first, and the far end is a NAME — a walk that cannot name the next step is not a walk
    assert_eq!(neighbours[0]["other"], "/projects/amem");
    assert_eq!(neighbours[0]["direction"], "out");
    assert_eq!(
        neighbours[1]["direction"], "in",
        "redb → amem is an INBOUND edge for amem"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_and_isolated_are_different_http_answers() {
    let router = router_with_graph("g31-404").await;

    let (missing, body) = get(&router, "/v1/graph/node/does-not-exist").await;
    assert_eq!(
        missing,
        StatusCode::NOT_FOUND,
        "unknown must be 404: {body}"
    );
    assert!(
        body["error"]
            .as_str()
            .unwrap_or_default()
            .contains("topics"),
        "the 404 must point at a way forward, got: {body}"
    );

    let (isolated, body) = get(&router, "/v1/graph/node/lonely").await;
    assert_eq!(isolated, StatusCode::OK, "isolated exists: {body}");
    assert_eq!(
        body["neighbours"].as_array().map(|a| a.len()),
        Some(0),
        "isolated must be a 200 with no edges: {body}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_path_carries_its_hops_and_reports_no_path_without_an_error() {
    let router = router_with_graph("g31-path").await;

    let (status, body) = get(&router, "/v1/graph/path?from=redb&to=/projects/amem").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["found"], true);
    assert_eq!(body["hops"], 2, "redb → amem → /projects/amem: {body}");
    assert_eq!(body["truncated"], false);

    let (status, body) = get(&router, "/v1/graph/path?from=lonely&to=redb").await;
    assert_eq!(
        status,
        StatusCode::OK,
        "no path is a normal answer, not an error: {body}"
    );
    assert_eq!(body["found"], false);
    assert_eq!(body["truncated"], false, "nothing was cut short here");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn topics_say_what_they_are_derived_from() {
    let router = router_with_graph("g31-topics").await;
    let (status, body) = get(&router, "/v1/graph/topics").await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert!(
        body["derived_from"]
            .as_str()
            .unwrap_or_default()
            .contains("item keys"),
        "a derived answer must declare its source: {body}"
    );
    let topics = body["topics"].as_array().expect("topics array");
    let names: Vec<&str> = topics.iter().filter_map(|t| t["topic"].as_str()).collect();
    assert!(
        names.contains(&"workspace"),
        "expected workspace in {names:?}"
    );
    assert!(names.contains(&"amem"), "expected amem in {names:?}");
    assert!(names.contains(&"misc"), "expected misc in {names:?}");
}
