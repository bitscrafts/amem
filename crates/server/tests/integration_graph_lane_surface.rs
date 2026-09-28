//! spec-24 acceptance: the graph-lane route (R1/R3) and the base-search
//! byte-identity control (R2 + R2-CONTROL).
//!
//! Compiled only with `entity-graph,llm` (`graph_lane::graph_lane` and
//! `AgentMemory::graph_lane_retrieve` only exist under `entity-graph`).
//!
//! ## Why this uses `MockEmbedder`, not a real-store HTTP round trip
//!
//! `search.rs`'s score applies a temporal decay multiplier and the real
//! `FastEmbedEmbedder` (ONNX, multi-threaded) is not bit-exact call to call
//! — measured directly against a live `amem` process serving a real corpus
//! copy: five consecutive `GET .../search?q=pi&k=10` calls with NOTHING else
//! happening between them already produced two distinct response bodies (a
//! changed `md5sum` on the 5th call). That is pre-existing jitter in the base
//! system, unrelated to this spec's route. A literal byte-identity assertion
//! over that path is a coin flip regardless of whether `graph-lane` is ever
//! called, so it cannot be the proof R2 needs.
//!
//! `the_reader_does_not_change_ranking` in
//! `integration_entity_graph_surface.rs` established the precedent this file
//! follows for exactly this reason: one `Arc<dyn MemoryService>` built on
//! `MockEmbedder` (deterministic — same content/query always embeds to the
//! same vector), so the ONLY variable between two `search` calls is whatever
//! this spec's route does in between. That isolates the real question R2
//! asks ("does calling graph-lane change search") from the base system's own
//! unrelated non-determinism.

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

fn fresh_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("_tmp")
        .join("graph_lane_surface")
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

/// Two entities: "Pi" mentions item/pi-a and item/pi-b; "Ollama" mentions
/// item/pi-a only. So item/pi-a has entity_count=2, item/pi-b entity_count=1
/// — the same shape `graph_retrieval`'s own unit tests use, here proven
/// through the real store + route.
fn seed_graph(dir: &Path) {
    let store = RedbStore::open(dir).expect("open store to seed graph");
    let mut b = GraphBuilder::new();
    b.add_item(
        "item/pi-a",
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
    b.add_item(
        "item/pi-b",
        &[("Pi".into(), "TOOL".into(), "an agent CLI tool".into())],
        &[],
    );
    let (entities, relations, _stats) = b.finish();
    store
        .replace_entity_graph(&entities, &relations)
        .expect("seed graph");
}

async fn body_json(resp: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// R1: every item `graph-lane` returns is attributable to a matched
/// entity's `.items`, `entity_count` matches the label count, and the
/// higher-entity-count item (item/pi-a, matched by both Pi and Ollama)
/// outranks the lower one (item/pi-b, matched by Pi only).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn graph_lane_returns_the_union_of_matched_entities_items_correctly_ranked() {
    let dir = fresh_dir("r1-entity-to-items");
    seed_graph(&dir);
    let memory: Arc<dyn MemoryService> = Arc::new(
        AgentMemory::new(config_for(dir), Box::new(MockEmbedder::new(8)))
            .await
            .expect("AgentMemory::new"),
    );
    memory
        .store_insight("item/pi-a", "pi orchestrates agents via ollama", meta())
        .await
        .expect("store item/pi-a");
    memory
        .store_insight("item/pi-b", "pi is a CLI tool", meta())
        .await
        .expect("store item/pi-b");

    let router = build_router(AppState {
        memory,
        bearer_token: None,
        entity_graph_enabled: true,
    });

    let req = Request::builder()
        .method("GET")
        .uri("/v1/memory/workspace/graph-lane?q=pi%20ollama&k=10")
        .body(Body::empty())
        .unwrap();
    let resp = router.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_json(resp).await;
    assert_eq!(body["lane"], "ok");

    let items = body["items"].as_array().expect("items array");
    assert_eq!(items.len(), 2, "both seeded items must appear: {body}");

    let a = items
        .iter()
        .find(|i| i["key"] == "item/pi-a")
        .expect("item/pi-a present");
    assert_eq!(a["entity_count"], 2);
    let a_entities: Vec<&str> = a["matched_entities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(a_entities, vec!["Ollama", "Pi"]);

    let b = items
        .iter()
        .find(|i| i["key"] == "item/pi-b")
        .expect("item/pi-b present");
    assert_eq!(b["entity_count"], 1);

    // Ranking: entity_count=2 outranks entity_count=1.
    assert_eq!(
        items[0]["key"], "item/pi-a",
        "higher entity_count ranks first: {body}"
    );
}

/// R3-CONTROL: an entity match with items that no longer exist (evicted /
/// never stored) must be silently skipped, never surfaced as an error or a
/// phantom item — this spec's "Error handling expectations" section.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_matched_entity_whose_items_do_not_resolve_yields_no_result_never_an_error() {
    let dir = fresh_dir("r1-missing-items-fail-open");
    seed_graph(&dir);
    // Deliberately never call store_insight: item/pi-a and item/pi-b are
    // named by the graph but absent from ITEMS (as if archived/evicted).
    let memory: Arc<dyn MemoryService> = Arc::new(
        AgentMemory::new(config_for(dir), Box::new(MockEmbedder::new(8)))
            .await
            .expect("AgentMemory::new"),
    );
    let router = build_router(AppState {
        memory,
        bearer_token: None,
        entity_graph_enabled: true,
    });

    let req = Request::builder()
        .method("GET")
        .uri("/v1/memory/workspace/graph-lane?q=pi&k=10")
        .body(Body::empty())
        .unwrap();
    let resp = router.oneshot(req).await.unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "a graph naming absent items must fail OPEN (empty lane), never error"
    );
    let body = body_json(resp).await;
    assert_eq!(body["lane"], "empty");
    assert_eq!(body["items"].as_array().unwrap().len(), 0);
}

/// R2 + R2-CONTROL: calling `graph-lane` must not change what `search`
/// returns, in either direction — with or without a matching entity.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn calling_graph_lane_never_changes_base_search_results() {
    let dir = fresh_dir("r2-base-unchanged");
    seed_graph(&dir);
    let concrete = AgentMemory::new(config_for(dir), Box::new(MockEmbedder::new(8)))
        .await
        .expect("AgentMemory::new");
    concrete
        .store_insight("item/pi-a", "pi orchestrates agents via ollama", meta())
        .await
        .expect("store item/pi-a");
    concrete
        .store_insight("item/pi-b", "pi is a CLI tool", meta())
        .await
        .expect("store item/pi-b");
    // Fulltext/vector visibility is batched (see memory.rs's `store_insight`
    // doc comment) -- flush BEFORE wrapping in the trait object, or `search`
    // below sees an empty index regardless of what this test does.
    concrete.flush().await.expect("flush for search visibility");
    let memory: Arc<dyn MemoryService> = Arc::new(concrete);

    let router = build_router(AppState {
        memory,
        bearer_token: None,
        entity_graph_enabled: true,
    });

    let search_req = || {
        Request::builder()
            .method("GET")
            .uri("/v1/memory/workspace/search?q=pi&k=10")
            .body(Body::empty())
            .unwrap()
    };

    // Capture #1: before any graph-lane call. Assert non-empty so this is a
    // real comparison, not two empty bodies trivially matching each other.
    let resp1 = router.clone().oneshot(search_req()).await.unwrap();
    assert!(resp1.status().is_success());
    let bytes1 = axum::body::to_bytes(resp1.into_body(), usize::MAX)
        .await
        .unwrap();
    let json1: serde_json::Value = serde_json::from_slice(&bytes1).unwrap();
    assert!(
        !json1["results"].as_array().unwrap().is_empty(),
        "search must return real results for this comparison to mean anything"
    );

    // Exercise graph-lane (a query that DOES match).
    let lane_req = Request::builder()
        .method("GET")
        .uri("/v1/memory/workspace/graph-lane?q=pi&k=10")
        .body(Body::empty())
        .unwrap();
    let lane_resp = router.clone().oneshot(lane_req).await.unwrap();
    assert_eq!(lane_resp.status(), StatusCode::OK);

    // Capture #2: after the graph-lane call.
    let resp2 = router.clone().oneshot(search_req()).await.unwrap();
    assert!(resp2.status().is_success());
    let bytes2 = axum::body::to_bytes(resp2.into_body(), usize::MAX)
        .await
        .unwrap();

    assert_eq!(
        bytes1, bytes2,
        "search results must be byte-identical after calling graph-lane"
    );

    // R2-CONTROL: a query matching zero entities.
    let control_req = Request::builder()
        .method("GET")
        .uri("/v1/memory/workspace/graph-lane?q=zzzznotinthegraph&k=10")
        .body(Body::empty())
        .unwrap();
    let control_resp = router.clone().oneshot(control_req).await.unwrap();
    assert_eq!(control_resp.status(), StatusCode::OK);
    let control_body = body_json(control_resp).await;
    assert_eq!(control_body["lane"], "empty");
    assert_eq!(control_body["items"].as_array().unwrap().len(), 0);

    // Capture #3: after the empty-lane control call.
    let resp3 = router.oneshot(search_req()).await.unwrap();
    assert!(resp3.status().is_success());
    let bytes3 = axum::body::to_bytes(resp3.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        bytes1, bytes3,
        "search results must be byte-identical after the empty-lane control"
    );
}

/// R3: `exclude_keys` lets a caller merge base search + graph-lane with zero
/// duplicate keys, and every returned lane item carries a non-empty label.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exclude_keys_produces_a_duplicate_free_merge_with_labels() {
    let dir = fresh_dir("r3-union-dedup");
    seed_graph(&dir);
    let concrete = AgentMemory::new(config_for(dir), Box::new(MockEmbedder::new(8)))
        .await
        .expect("AgentMemory::new");
    concrete
        .store_insight("item/pi-a", "pi orchestrates agents via ollama", meta())
        .await
        .expect("store item/pi-a");
    concrete
        .store_insight("item/pi-b", "pi is a CLI tool", meta())
        .await
        .expect("store item/pi-b");
    concrete.flush().await.expect("flush for search visibility");
    let memory: Arc<dyn MemoryService> = Arc::new(concrete);

    let router = build_router(AppState {
        memory,
        bearer_token: None,
        entity_graph_enabled: true,
    });

    // Base search returns item/pi-a ("ollama" appears only in its content).
    let search_req = Request::builder()
        .method("GET")
        .uri("/v1/memory/workspace/search?q=ollama&k=1")
        .body(Body::empty())
        .unwrap();
    let search_resp = router.clone().oneshot(search_req).await.unwrap();
    let search_body = body_json(search_resp).await;
    let base_keys: Vec<String> = search_body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["key"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        base_keys.len(),
        1,
        "k=1 must return exactly one base result"
    );

    let lane_req = Request::builder()
        .method("GET")
        .uri(format!(
            "/v1/memory/workspace/graph-lane?q=pi&k=10&exclude_keys={}",
            base_keys.join(",")
        ))
        .body(Body::empty())
        .unwrap();
    let lane_resp = router.oneshot(lane_req).await.unwrap();
    assert_eq!(lane_resp.status(), StatusCode::OK);
    let lane_body = body_json(lane_resp).await;
    let lane_items = lane_body["items"].as_array().unwrap();

    for item in lane_items {
        let key = item["key"].as_str().unwrap();
        assert!(
            !base_keys.contains(&key.to_string()),
            "lane returned a key already excluded: {key}"
        );
        let labels = item["matched_entities"].as_array().unwrap();
        assert!(
            !labels.is_empty(),
            "every lane item must carry a label: {item}"
        );
    }

    let mut merged: Vec<String> = base_keys.clone();
    merged.extend(
        lane_items
            .iter()
            .map(|i| i["key"].as_str().unwrap().to_string()),
    );
    let unique: std::collections::HashSet<&String> = merged.iter().collect();
    assert_eq!(
        unique.len(),
        merged.len(),
        "merged keys must have zero duplicates: {merged:?}"
    );
}
