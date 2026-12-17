//! Smoke tests for `agent-memory-mcp`'s MCP tool surface.
//!
//! Two layers of tests:
//!
//! 1. Tool-handler tests (per `PLAN.md`'s "Testing Strategy"): drive the tool
//!    methods directly on an `AgentMemoryTools` instance backed by a
//!    `MockEmbedder`-powered `AgentMemory` over a `_tmp/` data dir.
//! 2. Stateless-transport tests: drive the production `axum::Router` built by
//!    `agent_memory_mcp::build_router` in-process via
//!    `tower::ServiceExt::oneshot` (no real socket), asserting the stateless
//!    Streamable HTTP contract — no `Mcp-Session-Id` required or issued,
//!    direct `application/json` responses, and survival across service
//!    rebuilds (restart semantics).

use std::{path::PathBuf, sync::Arc};

use agent_memory_core::{
    AgentMemory, MemoryService,
    config::{MemoryConfig, VectorBackendKind},
    embedder::MockEmbedder,
};
use agent_memory_mcp::tools::{AgentMemoryTools, SearchMemoryInput, StoreInsightInput};
use axum::body::Body;
use rmcp::handler::server::wrapper::Parameters;
use tower::ServiceExt;

/// Build a `MemoryConfig` pointing at a `_tmp/` subdirectory.
/// The data dir is created fresh for each test to ensure isolation.
fn make_config(subdir: &str) -> MemoryConfig {
    let data_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..") // crates/
        .join("..") // workspace root
        .join("_tmp")
        .join(subdir);
    // Clean up any previous run's data so tests are hermetic.
    if data_dir.exists() {
        let _ = std::fs::remove_dir_all(&data_dir);
    }
    std::fs::create_dir_all(&data_dir).expect("failed to create _tmp data dir");
    MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    }
}

/// Build `Arc<dyn MemoryService>` from a config, using `MockEmbedder`.
async fn make_memory(config: MemoryConfig) -> Arc<dyn MemoryService> {
    Arc::new(
        AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
            .await
            .expect("AgentMemory::new failed"),
    )
}

/// Call the `health_check` MCP tool via an in-process handler and assert the
/// response contains `"status": "ok"`.
///
/// Verifies:
/// - The returned JSON string parses correctly with `status == "ok"`.
/// - The `timestamp` field is a valid string.
/// - No bearer token is required (health_check skips auth unconditionally).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_health_check_tool() {
    let config = make_config("mcp-health-test");
    let memory = make_memory(config).await;
    let tools = AgentMemoryTools::new(memory, None);

    let result = tools.health_check();

    let json: serde_json::Value =
        serde_json::from_str(&result).expect("health_check returned invalid JSON");
    assert_eq!(json["status"], "ok", "expected status == \"ok\"");
    assert!(
        json["timestamp"].is_string(),
        "timestamp should be a string, got: {:?}",
        json["timestamp"]
    );
}

/// Store an insight via `store_insight`, then search for it via `search_memory`,
/// and verify the round-trip produces valid JSON responses.
///
/// Verifies:
/// - `store_insight` returns `{ "stored": true, "key": "test-key" }`.
/// - `search_memory` returns a valid JSON array (may be empty when HNSW has
///   fewer items than `calibration_sample_size`; the point is no panic/error).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_store_and_search_roundtrip() {
    let config = make_config("mcp-roundtrip-test");
    let memory = make_memory(config).await;
    let tools = AgentMemoryTools::new(memory, None);

    // Store an insight.
    let store_result = tools
        .store_insight(
            Parameters(StoreInsightInput {
                key: "test-key".into(),
                content: "process pooling gives ten times speedup".into(),
                topic: "demo-repo".into(),
                tags: vec![],
                scope: "topic".into(),
                importance: 0.8,
                insight_type: None,
            }),
            rmcp::model::Extensions::new(),
        )
        .await;

    let store_json: serde_json::Value =
        serde_json::from_str(&store_result).expect("store_insight returned invalid JSON");
    assert_eq!(
        store_json["stored"], true,
        "store_insight should return stored == true, got: {store_json}"
    );
    assert_eq!(
        store_json["key"], "test-key",
        "store_insight should echo the key, got: {store_json}"
    );

    // Search for the stored insight.
    let search_result = tools
        .search_memory(
            Parameters(SearchMemoryInput {
                query: "process pooling".into(),
                topic: Some("demo-repo".into()),
                k: 5,
                type_filter: None,
            }),
            rmcp::model::Extensions::new(),
        )
        .await;

    // The result must be a valid JSON array. HNSW calibration requires
    // `calibration_sample_size` (4) items before it serves results; with
    // only one item stored the array may be empty — that's acceptable here.
    let search_json: serde_json::Value =
        serde_json::from_str(&search_result).expect("search_memory returned invalid JSON");
    assert!(
        search_json.is_array(),
        "search_memory should return a JSON array, got: {search_json}"
    );
}

/// Call a tool without a valid bearer token and assert the tool returns an
/// unauthorized error. Also verify health_check still works without auth.
///
/// Verifies:
/// - `search_memory` with an empty `Extensions` (no HTTP parts → no Authorization
///   header) returns a JSON error containing "unauthorized".
/// - `health_check` on the same handler returns `status == "ok"` (health_check
///   never checks auth, per PLAN.md).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_bearer_token_rejects_unauthorized() {
    let config = make_config("mcp-auth-test");
    let memory = make_memory(config).await;
    // Construct with a required bearer token.
    let tools = AgentMemoryTools::new(memory, Some("secret".into()));

    // Call search_memory with empty Extensions — no Authorization header present.
    let result = tools
        .search_memory(
            Parameters(SearchMemoryInput {
                query: "anything".into(),
                topic: None,
                k: 5,
                type_filter: None,
            }),
            rmcp::model::Extensions::new(),
        )
        .await;

    assert!(
        result.contains("unauthorized"),
        "search_memory without bearer token should return an error containing \"unauthorized\", \
         got: {result}"
    );

    // health_check must never require auth.
    let health = tools.health_check();
    let health_json: serde_json::Value =
        serde_json::from_str(&health).expect("health_check returned invalid JSON");
    assert_eq!(
        health_json["status"], "ok",
        "health_check should return ok even when bearer_token is configured, got: {health_json}"
    );
}

// ---------------------------------------------------------------------------
// Stateless Streamable HTTP transport tests (drive the production router)
// ---------------------------------------------------------------------------

/// Build the production router (no bearer token) over a fresh `_tmp/` data dir.
async fn make_router(subdir: &str) -> axum::Router {
    let memory = make_memory(make_config(subdir)).await;
    agent_memory_mcp::build_router(memory, None)
}

/// Build a POST /mcp request carrying the given JSON-RPC message.
///
/// No `Mcp-Session-Id` header is set — the stateless contract under test is
/// precisely that none is needed.
fn mcp_post(body: &serde_json::Value) -> axum::http::Request<Body> {
    axum::http::Request::builder()
        .method("POST")
        .uri("/mcp")
        // A Host header is mandatory in HTTP/1.1 and rmcp's DNS-rebinding
        // validation rejects requests without one even when allowed-host
        // filtering is disabled; synthetic oneshot requests must set it
        // explicitly. Uses the production hostname to mirror deployment.
        .header("host", "127.0.0.1:7421")
        .header("accept", "application/json, text/event-stream")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("valid request")
}

/// JSON-RPC `initialize` request body.
fn initialize_body() -> serde_json::Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "mcp-smoke-test", "version": "0.0.0" }
        }
    })
}

/// JSON-RPC `tools/call` request body invoking the auth-free `health_check`.
fn health_check_call_body() -> serde_json::Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": { "name": "health_check", "arguments": {} }
    })
}

/// Collect a response body into a parsed JSON value.
async fn body_json(response: axum::http::Response<Body>) -> serde_json::Value {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("failed to read response body");
    serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "response body is not valid JSON ({e}): {:?}",
            String::from_utf8_lossy(&bytes)
        )
    })
}

/// t1: a `tools/call` POST without any `Mcp-Session-Id` header must succeed
/// (HTTP 200 with a valid JSON-RPC result) — the stateless contract.
///
/// Verifies:
/// - `initialize` succeeds (HTTP 200) with no session header sent.
/// - A subsequent `tools/call` with no session header returns HTTP 200 and a
///   JSON-RPC message containing `result` and no `error`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stateless_tool_call_without_session_header() {
    let router = make_router("mcp-stateless-call-test").await;

    let init_resp = router
        .clone()
        .oneshot(mcp_post(&initialize_body()))
        .await
        .expect("initialize request failed");
    assert_eq!(
        init_resp.status(),
        axum::http::StatusCode::OK,
        "initialize without session header should return 200"
    );

    let call_resp = router
        .oneshot(mcp_post(&health_check_call_body()))
        .await
        .expect("tools/call request failed");
    assert_eq!(
        call_resp.status(),
        axum::http::StatusCode::OK,
        "tools/call without Mcp-Session-Id should return 200 in stateless mode"
    );

    let json = body_json(call_resp).await;
    assert!(
        json.get("result").is_some(),
        "tools/call response should contain a JSON-RPC result, got: {json}"
    );
    assert!(
        json.get("error").is_none(),
        "tools/call response should not contain a JSON-RPC error, got: {json}"
    );
}

/// t2: the `initialize` HTTP response must NOT contain an `Mcp-Session-Id`
/// header — stateless servers issue no sessions.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_session_id_issued() {
    let router = make_router("mcp-no-session-id-test").await;

    let init_resp = router
        .oneshot(mcp_post(&initialize_body()))
        .await
        .expect("initialize request failed");
    assert_eq!(init_resp.status(), axum::http::StatusCode::OK);
    assert!(
        init_resp.headers().get("mcp-session-id").is_none(),
        "stateless initialize must not issue an Mcp-Session-Id header, got: {:?}",
        init_resp.headers().get("mcp-session-id")
    );
}

/// t3: a tool call must still succeed against a freshly rebuilt service
/// (restart semantics) — no 404 "Session not found" for clients that
/// initialized against the previous instance.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn survives_service_rebuild() {
    // First service instance: full client flow (initialize + tools/call).
    let router = make_router("mcp-rebuild-test-a").await;
    let init_resp = router
        .clone()
        .oneshot(mcp_post(&initialize_body()))
        .await
        .expect("initialize request failed");
    assert_eq!(init_resp.status(), axum::http::StatusCode::OK);
    let call_resp = router
        .oneshot(mcp_post(&health_check_call_body()))
        .await
        .expect("tools/call request failed");
    assert_eq!(call_resp.status(), axum::http::StatusCode::OK);
    // First instance dropped here — simulates a server restart.

    // Fresh service instance: the same client continues its flow with another
    // tools/call. Must succeed — no 404, no session re-negotiation.
    let router2 = make_router("mcp-rebuild-test-b").await;
    let call_resp2 = router2
        .oneshot(mcp_post(&health_check_call_body()))
        .await
        .expect("tools/call request after rebuild failed");
    assert_eq!(
        call_resp2.status(),
        axum::http::StatusCode::OK,
        "tools/call against a rebuilt service must succeed (no 404 Session not found)"
    );
    let json = body_json(call_resp2).await;
    assert!(
        json.get("result").is_some(),
        "tools/call after rebuild should contain a JSON-RPC result, got: {json}"
    );
}

/// t4: `tools/call` responses use `Content-Type: application/json` (JSON
/// direct-response mode), not `text/event-stream` SSE framing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn json_response_content_type() {
    let router = make_router("mcp-json-content-type-test").await;

    let call_resp = router
        .oneshot(mcp_post(&health_check_call_body()))
        .await
        .expect("tools/call request failed");
    assert_eq!(call_resp.status(), axum::http::StatusCode::OK);

    let content_type = call_resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    assert!(
        content_type.starts_with("application/json"),
        "tools/call response Content-Type should be application/json, got: {content_type}"
    );
    assert!(
        !content_type.starts_with("text/event-stream"),
        "tools/call response must not use SSE framing, got: {content_type}"
    );
}
