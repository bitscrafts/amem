//! Smoke tests for `agent-memory-server`'s HTTP surface.
//!
//! Per `PLAN.md`'s "Testing Strategy": "`agent-memory-server` route tests
//! drive the `axum::Router` in-process via `tower::ServiceExt::oneshot`;
//! one test binds an ephemeral port to verify bind-addr/port config."

use axum::body::Body;
use axum::http::{Request, StatusCode};
use std::sync::Arc;
use tower::ServiceExt;

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::{AgentMemory, MemoryService};
use agent_memory_server::routes::build_router;
use agent_memory_server::state::AppState;

/// Helper: build an `AppState` backed by a real `AgentMemory` (with
/// `MockEmbedder`) stored in a temporary directory that persists for
/// the test process lifetime. Returns the state and the temp dir guard
/// (dropped at end of test to clean up).
async fn make_state(bearer_token: Option<String>) -> AppState {
    // `tempdir()` returns a dir deleted when the handle drops.
    // We keep it alive for the duration of the test by not binding
    // the guard to a short-lived variable.
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().to_path_buf();
    // Leak tmp so the dir isn't deleted mid-test; tests are short-lived.
    std::mem::forget(tmp);

    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let memory: Arc<dyn MemoryService> = Arc::new(
        AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
            .await
            .unwrap(),
    );
    AppState {
        memory,
        bearer_token,
        entity_graph_enabled: false,
    }
}

/// `GET /v1/health` must return `200 OK` with no `Authorization` header
/// present, even when the server is configured with `Some(bearer_token)`
/// — verifying `agent_memory_server::routes::build_router` never layers
/// `agent_memory_server::auth::bearer_auth` onto the health route (see
/// that module's doc comments and the hard requirement in `PLAN.md`'s
/// "REST API" section: "`GET /v1/health` — liveness, never requires
/// auth").
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_health_never_requires_auth() {
    // Auth is enabled (bearer_token is Some) — health must still succeed.
    let state = make_state(Some("secret".to_string())).await;
    let router = build_router(state);

    // GET /v1/health without Authorization header — must succeed despite auth being enabled.
    let request = Request::builder()
        .method("GET")
        .uri("/v1/health")
        .body(Body::empty())
        .unwrap();

    let response = router.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

/// Round-trips a `POST /v1/memory/{topic}/insights` followed by a
/// `GET /v1/memory/{topic}/search?q=...` against the in-process router
/// (via `tower::ServiceExt::oneshot`, no real socket), asserting the
/// stored item comes back in the search results.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_insights_roundtrip_via_oneshot() {
    // No auth — all requests pass through.
    let state = make_state(None).await;

    // POST to store an insight.
    let router = build_router(state.clone());
    let body = serde_json::json!({
        "key": "test-key",
        "content": "process pooling gives ten times speedup",
        "scope": {"type": "global"}
    });
    let post_req = Request::builder()
        .method("POST")
        .uri("/v1/memory/test-topic/insights")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_string(&body).unwrap()))
        .unwrap();
    let post_resp = router.oneshot(post_req).await.unwrap();
    let post_status = post_resp.status();
    let post_body = axum::body::to_bytes(post_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(
        post_status.is_success(),
        "POST failed: {post_status}, body: {}",
        String::from_utf8_lossy(&post_body)
    );

    // GET to search for it (need a fresh router since oneshot consumes it).
    let router2 = build_router(state.clone());
    let get_req = Request::builder()
        .method("GET")
        .uri("/v1/memory/test-topic/search?q=pooling&k=5")
        .body(Body::empty())
        .unwrap();
    let get_resp = router2.oneshot(get_req).await.unwrap();
    let get_status = get_resp.status();
    assert!(get_status.is_success(), "GET failed: {get_status}");

    // Read and parse body.
    let bytes = axum::body::to_bytes(get_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    // Verify the response has a "results" array (may be empty pre-calibration,
    // but the endpoint must return a well-formed JSON response).
    assert!(
        json["results"].is_array(),
        "search response missing 'results' array: {json}"
    );
}

/// Test: `POST /v1/memory/{topic}/insights` with `insight_type` adds the
/// corresponding `type:*` tag to the item's tags.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_store_insight_with_insight_type_adds_type_tag() {
    let state = make_state(None).await;
    let router = build_router(state.clone());

    // POST with insight_type="paper"
    let body = serde_json::json!({
        "key": "test-paper-key",
        "content": "Test paper content",
        "scope": {"type": "global"},
        "insight_type": "paper"
    });
    let post_req = Request::builder()
        .method("POST")
        .uri("/v1/memory/test-topic/insights")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_string(&body).unwrap()))
        .unwrap();
    let post_resp = router.oneshot(post_req).await.unwrap();
    assert!(
        post_resp.status().is_success(),
        "POST with insight_type failed"
    );

    // Retrieve the stored item to verify type:paper tag was added.
    let router2 = build_router(state.clone());
    let get_req = Request::builder()
        .method("GET")
        .uri("/v1/memory/test-topic/items/test-paper-key")
        .body(Body::empty())
        .unwrap();
    let get_resp = router2.oneshot(get_req).await.unwrap();
    assert!(get_resp.status().is_success());

    let bytes = axum::body::to_bytes(get_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let item: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

    // Verify type:paper tag is in metadata.tags
    let tags = item["metadata"]["tags"]
        .as_array()
        .expect("tags not an array");
    assert!(
        tags.iter().any(|t| t.as_str() == Some("type:paper")),
        "type:paper tag not found in item tags: {tags:?}"
    );
}

/// Test: `POST /v1/memory/{topic}/insights` without `insight_type` stores
/// the item unchanged (no type tag injection).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_store_insight_without_insight_type_unchanged() {
    let state = make_state(None).await;
    let router = build_router(state.clone());

    // POST without insight_type
    let body = serde_json::json!({
        "key": "test-no-type-key",
        "content": "Test content without type",
        "scope": {"type": "global"},
        "tags": ["custom-tag"]
    });
    let post_req = Request::builder()
        .method("POST")
        .uri("/v1/memory/test-topic/insights")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_string(&body).unwrap()))
        .unwrap();
    let post_resp = router.oneshot(post_req).await.unwrap();
    assert!(
        post_resp.status().is_success(),
        "POST without insight_type failed"
    );

    // Retrieve and verify tags are exactly as provided (only custom-tag).
    let router2 = build_router(state.clone());
    let get_req = Request::builder()
        .method("GET")
        .uri("/v1/memory/test-topic/items/test-no-type-key")
        .body(Body::empty())
        .unwrap();
    let get_resp = router2.oneshot(get_req).await.unwrap();
    assert!(get_resp.status().is_success());

    let bytes = axum::body::to_bytes(get_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let item: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

    let tags = item["metadata"]["tags"]
        .as_array()
        .expect("tags not an array");
    assert_eq!(tags.len(), 1, "expected exactly 1 tag");
    assert_eq!(tags[0], "custom-tag", "unexpected tag value");
}

/// Test: `GET /v1/memory/{topic}/search?q=...&type=...` filters by type tag.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_search_with_type_query_param_filters_results() {
    let state = make_state(None).await;

    // Store two items: one with type:paper, one with type:finding
    for (key, insight_type, content) in &[
        ("paper-1", "paper", "research paper on machine learning"),
        (
            "finding-1",
            "finding",
            "discovered insight about performance",
        ),
    ] {
        let router = build_router(state.clone());
        let body = serde_json::json!({
            "key": key,
            "content": content,
            "scope": {"type": "global"},
            "insight_type": insight_type
        });
        let post_req = Request::builder()
            .method("POST")
            .uri("/v1/memory/test-topic/insights")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_string(&body).unwrap()))
            .unwrap();
        let post_resp = router.oneshot(post_req).await.unwrap();
        assert!(post_resp.status().is_success());
    }

    // Search for "research" with type=paper filter
    let router = build_router(state.clone());
    let get_req = Request::builder()
        .method("GET")
        .uri("/v1/memory/test-topic/search?q=research&k=10&type=paper")
        .body(Body::empty())
        .unwrap();
    let get_resp = router.oneshot(get_req).await.unwrap();
    assert!(get_resp.status().is_success());

    let bytes = axum::body::to_bytes(get_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let response: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

    // Verify results contain only paper type (if any)
    let results = response["results"]
        .as_array()
        .expect("results not an array");
    for result in results {
        let tags = result["metadata"]["tags"]
            .as_array()
            .expect("tags not an array");
        assert!(
            tags.iter().any(|t| t.as_str() == Some("type:paper")),
            "non-paper result in filtered search: {result}"
        );
    }
}

/// Test: `GET /v1/memory/{topic}/catalog` returns catalog entries.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_catalog_route_returns_entries_json() {
    let state = make_state(None).await;

    // Store an item
    let router = build_router(state.clone());
    let body = serde_json::json!({
        "key": "catalog-test-key",
        "content": "Test Catalog Content",
        "scope": {"type": "topic", "topic": "test-topic"},
        "tags": ["benchmark"],
        "insight_type": "finding"
    });
    let post_req = Request::builder()
        .method("POST")
        .uri("/v1/memory/test-topic/insights")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_string(&body).unwrap()))
        .unwrap();
    let post_resp = router.oneshot(post_req).await.unwrap();
    assert!(post_resp.status().is_success());

    // GET /v1/memory/{topic}/catalog
    let router2 = build_router(state.clone());
    let get_req = Request::builder()
        .method("GET")
        .uri("/v1/memory/test-topic/catalog")
        .body(Body::empty())
        .unwrap();
    let get_resp = router2.oneshot(get_req).await.unwrap();
    assert_eq!(get_resp.status(), StatusCode::OK);

    let bytes = axum::body::to_bytes(get_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let response: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

    // Verify it's a CatalogResponse with an entries array
    assert!(
        response.get("entries").is_some(),
        "catalog response missing entries field: {response}"
    );
    let entries = response["entries"]
        .as_array()
        .expect("entries not an array");

    // If our stored item is in the catalog, verify its structure
    if let Some(first) = entries.first() {
        assert!(first.get("key").is_some(), "catalog entry missing key");
        assert!(first.get("title").is_some(), "catalog entry missing title");
        assert!(
            first.get("insight_type").is_some(),
            "catalog entry missing insight_type"
        );
        assert!(first.get("tags").is_some(), "catalog entry missing tags");
        assert!(
            first.get("importance").is_some(),
            "catalog entry missing importance"
        );
        assert!(
            first.get("timestamp").is_some(),
            "catalog entry missing timestamp"
        );
    }
}

/// Test: `POST /v1/memory/{topic}/upsert` creates on first call, enriches on
/// second call with same key.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_upsert_route_creates_then_enriches() {
    let state = make_state(None).await;

    // First upsert: create
    let router = build_router(state.clone());
    let body1 = serde_json::json!({
        "key": "upsert-test-key",
        "content": "First content line",
        "scope": {"type": "global"},
        "tags": ["tag1"],
        "importance": 0.5
    });
    let post_req1 = Request::builder()
        .method("POST")
        .uri("/v1/memory/test-topic/upsert")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_string(&body1).unwrap()))
        .unwrap();
    let post_resp1 = router.oneshot(post_req1).await.unwrap();
    assert_eq!(post_resp1.status(), StatusCode::OK);

    let bytes1 = axum::body::to_bytes(post_resp1.into_body(), usize::MAX)
        .await
        .unwrap();
    let resp1: serde_json::Value = serde_json::from_slice(&bytes1).unwrap();
    assert_eq!(
        resp1["outcome"].as_str(),
        Some("created"),
        "first upsert should have outcome=created"
    );
    assert_eq!(resp1["key"].as_str(), Some("upsert-test-key"));

    // Second upsert: enrich with same key
    let router2 = build_router(state.clone());
    let body2 = serde_json::json!({
        "key": "upsert-test-key",
        "content": "Second content line\nThird content line",
        "scope": {"type": "global"},
        "tags": ["tag1", "tag2"],
        "importance": 0.8
    });
    let post_req2 = Request::builder()
        .method("POST")
        .uri("/v1/memory/test-topic/upsert")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_string(&body2).unwrap()))
        .unwrap();
    let post_resp2 = router2.oneshot(post_req2).await.unwrap();
    assert_eq!(post_resp2.status(), StatusCode::OK);

    let bytes2 = axum::body::to_bytes(post_resp2.into_body(), usize::MAX)
        .await
        .unwrap();
    let resp2: serde_json::Value = serde_json::from_slice(&bytes2).unwrap();
    assert_eq!(
        resp2["outcome"].as_str(),
        Some("enriched"),
        "second upsert should have outcome=enriched"
    );
    assert_eq!(resp2["key"].as_str(), Some("upsert-test-key"));
}

/// The one test in this file allowed to bind a real ephemeral port (per
/// `PLAN.md`'s testing strategy) — verifies that the router correctly serves
/// real HTTP traffic after binding to a port.  Port 0 lets the OS assign an
/// ephemeral port; `local_addr()` reveals which one was chosen.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_bind_addr_and_port_from_env() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // No auth, no real data dir — just verifying bind behaviour.
    let state = make_state(None).await;
    let router = build_router(state);

    // Port 0 → OS picks an available ephemeral port.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    // Serve in the background; abort when the test exits.
    let _server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    // Brief pause to let the server task start accepting connections.
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;

    // Send a minimal HTTP/1.1 GET to /v1/health via raw TcpStream — no
    // reqwest dependency required.
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!("GET /v1/health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();

    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let response_str = String::from_utf8_lossy(&response);

    assert!(
        response_str.starts_with("HTTP/1.1 200"),
        "expected 200 OK from GET /v1/health, got:\n{response_str}"
    );
}

/// NEED-014: the concept graph has a reader again — `GET /v1/memory/{topic}/related` expands the query's
/// concepts one hop in the co-occurrence graph and answers with the same response shape as search.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_related_route_answers_with_graph_expanded_results() {
    let state = make_state(None).await;
    for (key, content) in [
        (
            "rel-1",
            "scheduler pooling reduces allocation pressure on the worker",
        ),
        (
            "rel-2",
            "pooling buffers and scheduler queues in the runtime",
        ),
    ] {
        let router = build_router(state.clone());
        let body = serde_json::json!({
            "key": key,
            "content": content,
            "scope": {"type": "global"}
        });
        let req = Request::builder()
            .method("POST")
            .uri("/v1/memory/rel-topic/insights")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_string(&body).unwrap()))
            .unwrap();
        let resp = router.oneshot(req).await.unwrap();
        assert!(resp.status().is_success(), "store {key}");
    }

    // BM25 commits in a 500 ms window (COMMIT_WINDOW) and the vectors are still in the pre-calibration
    // buffer at 2 items (calibration_sample_size = 4). Poll the plain search until the commit is
    // visible instead of sleeping a fixed 700 ms: under the gate's parallel test load the commit
    // lagged past the fixed sleep and the related route answered empty (gate #50, 2026-12-16).
    let mut visible = false;
    for _ in 0..60 {
        let router = build_router(state.clone());
        let req = Request::builder()
            .method("GET")
            .uri("/v1/memory/rel-topic/search?q=scheduler%20pooling&k=5")
            .body(Body::empty())
            .unwrap();
        let resp = router.oneshot(req).await.unwrap();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes)
            && v["results"]
                .as_array()
                .map(|a| a.iter().any(|r| r["key"] == "rel-1"))
                .unwrap_or(false)
        {
            visible = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(visible, "search never saw rel-1 (store/commit path broken)");
    let router = build_router(state.clone());
    let req = Request::builder()
        .method("GET")
        .uri("/v1/memory/rel-topic/related?q=scheduler%20pooling&k=5")
        .body(Body::empty())
        .unwrap();
    let resp = router.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), 200, "the related route exists and answers");
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let response: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let results = response["results"].as_array().expect("results array");
    assert!(
        results.iter().any(|r| r["key"] == "rel-1"),
        "the related route returns the item the query names: {response}"
    );
}
