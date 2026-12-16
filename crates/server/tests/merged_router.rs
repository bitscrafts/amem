//! Merged-router tests for the single `amem` binary (spec-01 Phase 2:
//! R8 one process/port, R9 one store, R10 one bin named `amem`).
//!
//! GREEN phase: the router under test is the production
//! `agent_memory_server::routes::build_router`, which merges the MCP router
//! (`agent_memory_mcp::build_router`) over the state's existing
//! `Arc<dyn MemoryService>` — one process, one `Arc`, one store.
//!
//! RED phase (recorded in the phase report): the same acceptance test
//! (`mcp_write_is_visible_to_rest_read`) was first run against a naive
//! merge that constructed a second `AgentMemory` for the MCP surface; it
//! failed with `404 Not Found` on the REST read while the MCP handshake and
//! the MCP write both succeeded, exactly as the spec's R9 note predicts.

use std::{path::PathBuf, sync::Arc};

use agent_memory_core::{
    AgentMemory, MemoryService,
    config::{MemoryConfig, VectorBackendKind},
    embedder::MockEmbedder,
};
use agent_memory_server::routes::build_router;
use agent_memory_server::state::AppState;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

/// Build a `MemoryConfig` pointing at a workspace-`_tmp/` subdirectory
/// (test artefacts under `_tmp/`, never system `/tmp` — G5).
fn make_config(subdir: &str) -> MemoryConfig {
    let data_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..") // crates/
        .join("..") // workspace root
        .join("_tmp")
        .join(subdir);
    // Clean any previous run's data so tests are hermetic.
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

async fn make_memory(subdir: &str) -> Arc<dyn MemoryService> {
    Arc::new(
        AgentMemory::new(make_config(subdir), Box::new(MockEmbedder::new(8)))
            .await
            .expect("AgentMemory::new failed"),
    )
}

async fn make_state(subdir: &str) -> AppState {
    AppState {
        memory: make_memory(subdir).await,
        bearer_token: None,
        entity_graph_enabled: false,
    }
}

/// Build a POST /mcp request carrying the given JSON-RPC message (same
/// header contract as `agent-memory-mcp`'s stateless transport tests).
fn mcp_post(body: &serde_json::Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("host", "127.0.0.1:7420")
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
            "clientInfo": { "name": "amem-merged-router-test", "version": "0.0.0" }
        }
    })
}

/// JSON-RPC `tools/call` request body.
fn tool_call_body(id: i32, tool: &str, arguments: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments }
    })
}

/// Parse a response body into JSON.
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

/// Extract the tool's JSON output text from a `tools/call` JSON-RPC result.
async fn tool_result_json(response: axum::http::Response<Body>) -> serde_json::Value {
    let json = body_json(response).await;
    assert!(
        json.get("error").is_none(),
        "tools/call must not return a JSON-RPC error, got: {json}"
    );
    let text = json["result"]["content"][0]["text"]
        .as_str()
        .expect("tools/call result content[0].text")
        .to_owned();
    serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("tool output is not valid JSON ({e}): {text}"))
}

/// R8: the merged router serves BOTH surfaces from one router —
/// `/v1/health` (REST) and `POST /mcp` `initialize` (MCP handshake).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn merged_router_serves_rest_and_mcp() {
    let state = make_state("mcp-merge-health").await;
    let router = build_router(state);

    let health_req = Request::builder()
        .method("GET")
        .uri("/v1/health")
        .body(Body::empty())
        .unwrap();
    let health_resp = router.clone().oneshot(health_req).await.unwrap();
    assert_eq!(health_resp.status(), StatusCode::OK, "REST health route");

    let init_resp = router
        .oneshot(mcp_post(&initialize_body()))
        .await
        .expect("initialize request failed");
    assert_eq!(init_resp.status(), StatusCode::OK, "MCP initialize");
}

/// R8: the MCP handshake succeeds purely through the in-process router —
/// no second listener is ever bound (no `TcpListener` for MCP anywhere in
/// this test; `oneshot` drives the router without a socket).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_initialize_needs_no_second_listener() {
    let state = make_state("mcp-merge-no-listener").await;
    let router = build_router(state);

    // No TcpListener is bound for MCP: the handshake is served by the same
    // router that serves REST, exercised in-process via tower oneshot.
    let init_resp = router
        .oneshot(mcp_post(&initialize_body()))
        .await
        .expect("initialize request failed");
    assert_eq!(
        init_resp.status(),
        StatusCode::OK,
        "MCP initialize must succeed with no dedicated MCP listener"
    );
    let json = body_json(init_resp).await;
    assert!(
        json.get("result").is_some(),
        "initialize must return a JSON-RPC result, got: {json}"
    );
}

/// R9 acceptance test: an item stored through the MCP tool on the merged
/// router is immediately visible to a REST item read on the same router.
/// (RED-phase output recorded in the phase report: with a second
/// `AgentMemory` for the MCP surface, this read returned 404.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_write_is_visible_to_rest_read() {
    let state = make_state("mcp-merge-visibility").await;
    // The production merged router: REST + MCP over ONE Arc<dyn
    // MemoryService>.
    let router = build_router(state);

    // Handshake first (stateless transport still expects initialize first).
    let init_resp = router
        .clone()
        .oneshot(mcp_post(&initialize_body()))
        .await
        .expect("initialize request failed");
    assert_eq!(init_resp.status(), StatusCode::OK);

    // Store an item through the MCP tool.
    let store_body = tool_call_body(
        3,
        "store_insight",
        serde_json::json!({
            "key": "phase2-merge-key",
            "content": "phase two merged router cross-visibility",
            "topic": "phase2-merge",
            "tags": [],
            "scope": "topic",
            "importance": 0.7
        }),
    );
    let store_resp = router
        .clone()
        .oneshot(mcp_post(&store_body))
        .await
        .expect("MCP tools/call failed");
    assert_eq!(store_resp.status(), StatusCode::OK);
    let tool_json = tool_result_json(store_resp).await;
    assert_eq!(
        tool_json["stored"], true,
        "MCP store_insight must report stored, got: {tool_json}"
    );

    // Read through the REST item route — same process, same store.
    let get_req = Request::builder()
        .method("GET")
        .uri("/v1/memory/phase2-merge/items/phase2-merge-key")
        .body(Body::empty())
        .unwrap();
    let get_resp = router.oneshot(get_req).await.unwrap();
    let status = get_resp.status();
    let bytes = axum::body::to_bytes(get_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "R9: REST read must see the MCP write (body: {})",
        String::from_utf8_lossy(&bytes)
    );
    let item: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(item["key"], "phase2-merge-key");
    assert_eq!(item["metadata"]["topic"], "phase2-merge");
}

/// R9 (reverse direction): an item written through a REST route is visible
/// to the MCP `catalog_memory` tool on the same router.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rest_write_is_visible_to_mcp_catalog() {
    let state = make_state("mcp-merge-rest-catalog").await;
    let router = build_router(state);

    // Store via the REST insights route.
    let post_body = serde_json::json!({
        "key": "phase2-catalog-key",
        "content": "# Catalog Title\nrest-written item",
        "scope": {"type": "topic", "topic": "phase2-catalog"},
        "tags": ["rest"],
        "importance": 0.8
    });
    let post_req = Request::builder()
        .method("POST")
        .uri("/v1/memory/phase2-catalog/insights")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_string(&post_body).unwrap()))
        .unwrap();
    let post_resp = router.clone().oneshot(post_req).await.unwrap();
    let status = post_resp.status();
    let bytes = axum::body::to_bytes(post_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(
        status.is_success(),
        "REST store failed: {status}, body: {}",
        String::from_utf8_lossy(&bytes)
    );

    // Catalog via the MCP tool.
    let init_resp = router
        .clone()
        .oneshot(mcp_post(&initialize_body()))
        .await
        .expect("initialize request failed");
    assert_eq!(init_resp.status(), StatusCode::OK);

    let call_resp = router
        .oneshot(mcp_post(&tool_call_body(
            4,
            "catalog_memory",
            serde_json::json!({ "topic": "phase2-catalog" }),
        )))
        .await
        .expect("MCP tools/call failed");
    assert_eq!(call_resp.status(), StatusCode::OK);
    let catalog = tool_result_json(call_resp).await;
    let entries = catalog.as_array().expect("catalog_memory returns an array");
    assert!(
        entries.iter().any(|e| e["key"] == "phase2-catalog-key"),
        "REST-written item must appear in the MCP catalog, got: {catalog}"
    );
}

/// R9: with `AGENT_MEMORY_REST_URL` set to a bogus URL, the merged router
/// build must still use the shared in-process store — the env-var mode fork
/// is gone (removed with `crates/mcp/src/main.rs`), so no proxy
/// client is constructed and no second redb is opened. A proxy-mode
/// implementation would fail here: the MCP tool call would be forwarded to
/// the unreachable bogus URL instead of storing into the shared store.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_env_var_selects_a_second_store() {
    // SAFETY (edition 2024): `set_var` is unsafe because env mutation is
    // process-global. No other test in this binary reads this variable —
    // the code that read it (the removed standalone binary's mode fork) no
    // longer exists — so the only behaviour affected is this test's.
    unsafe {
        std::env::set_var("AGENT_MEMORY_REST_URL", "http://127.0.0.1:1/bogus");
    }

    let state = make_state("mcp-merge-no-env").await;
    let router = build_router(state);

    // Store via MCP (a proxy-mode implementation would forward to the bogus
    // URL and fail).
    let init_resp = router
        .clone()
        .oneshot(mcp_post(&initialize_body()))
        .await
        .expect("initialize request failed");
    assert_eq!(init_resp.status(), StatusCode::OK);

    let store_body = tool_call_body(
        5,
        "store_insight",
        serde_json::json!({
            "key": "phase2-no-env-key",
            "content": "stored with a bogus AGENT_MEMORY_REST_URL set",
            "topic": "phase2-no-env",
            "tags": [],
            "scope": "topic",
            "importance": 0.6
        }),
    );
    let store_resp = router
        .clone()
        .oneshot(mcp_post(&store_body))
        .await
        .expect("MCP tools/call failed");
    assert_eq!(store_resp.status(), StatusCode::OK);
    let tool_json = tool_result_json(store_resp).await;
    assert_eq!(
        tool_json["stored"], true,
        "MCP store must succeed with AGENT_MEMORY_REST_URL set (the fork is gone), got: {tool_json}"
    );

    // And the shared store served it: REST read sees the item.
    let get_req = Request::builder()
        .method("GET")
        .uri("/v1/memory/phase2-no-env/items/phase2-no-env-key")
        .body(Body::empty())
        .unwrap();
    let get_resp = router.oneshot(get_req).await.unwrap();
    assert_eq!(
        get_resp.status(),
        StatusCode::OK,
        "REST read must see the MCP write with the env var set"
    );

    // SAFETY: see the set_var note above; restore for process hygiene.
    unsafe {
        std::env::remove_var("AGENT_MEMORY_REST_URL");
    }
}

/// R10: `cargo metadata --no-deps` must show exactly ONE `bin` target in
/// the workspace, and its name must be `amem`.
#[test]
fn workspace_builds_exactly_one_bin_named_amem() {
    // crates/<crate> -> crates -> workspace root
    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    let out = std::process::Command::new("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(&workspace_root)
        .output()
        .expect("cargo metadata must run");
    assert!(
        out.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let metadata: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("cargo metadata JSON");
    let bins: Vec<&str> = metadata["packages"]
        .as_array()
        .expect("packages array")
        .iter()
        .flat_map(|pkg| pkg["targets"].as_array().expect("targets array"))
        .filter(|t| {
            t["kind"]
                .as_array()
                .map(|ks| ks.iter().any(|k| k == "bin"))
                .unwrap_or(false)
        })
        .map(|t| t["name"].as_str().expect("target name"))
        .collect();
    assert_eq!(
        bins,
        vec!["amem"],
        "R10: the workspace must build exactly one bin target, named amem; got {bins:?}"
    );
}
