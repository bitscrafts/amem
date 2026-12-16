//! Auth matrix (Opus full review 2026-12-16, F01/F25): every route family — REST and the MCP
//! mount — must answer 401 without a valid bearer token when the router is built with one, and
//! `/v1/health` must stay open. Before this test existed, no route-family test asserted 401, so
//! dropping the middleware from `/v1/code/*`, `/v1/graph/*` or `/mcp` would have passed every test.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use std::sync::Arc;
use tower::ServiceExt;

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::{AgentMemory, MemoryService};
use agent_memory_server::routes::build_router;
use agent_memory_server::state::AppState;

const TOKEN: &str = "matrix-token";

async fn router() -> axum::Router {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().to_path_buf();
    std::mem::forget(tmp);
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: false,
    };
    let memory: Arc<dyn MemoryService> = Arc::new(
        AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
            .await
            .unwrap(),
    );
    build_router(AppState {
        memory,
        bearer_token: Some(TOKEN.to_string()),
        entity_graph_enabled: true,
    })
}

fn request(method: Method, uri: &str, token: Option<&str>) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    if uri == "/mcp" {
        b = b
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("host", "127.0.0.1");
    }
    b.header("content-type", "application/json")
        .body(Body::from(if uri == "/mcp" {
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"matrix","version":"0"}}}"#
        } else {
            "{}"
        }))
        .unwrap()
}

/// The protected surface: every family must be 401 with no token AND with a wrong token.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_route_family_requires_the_bearer_token() {
    let app = router().await;
    let cases: Vec<(Method, &str)> = vec![
        (Method::GET, "/v1/memory/t/catalog"),
        (Method::POST, "/v1/memory/t/insights"),
        (Method::GET, "/v1/memory/t/search?q=x"),
        (Method::GET, "/v1/memory/t/related?q=x"),
        (Method::POST, "/v1/memory/t/upsert"),
        (Method::GET, "/v1/memory/t/tag/x"),
        (Method::GET, "/v1/memory/t/items/k"),
        (Method::DELETE, "/v1/memory/t/items/k"),
        (Method::POST, "/v1/memory/consolidate"),
        (Method::GET, "/v1/memory/t/graph-context"),
        (Method::GET, "/v1/memory/t/graph-lane"),
        (Method::GET, "/v1/graph/stats"),
        (Method::GET, "/v1/graph/topics"),
        (Method::GET, "/v1/graph/node/x"),
        (Method::GET, "/v1/graph/path?a=x&b=y"),
        (Method::GET, "/v1/code/repo/files"),
        (Method::POST, "/v1/code/repo/facts"),
        (Method::DELETE, "/v1/code/repo"),
        (Method::POST, "/mcp"),
    ];
    for (method, uri) in cases {
        let r = app
            .clone()
            .oneshot(request(method.clone(), uri, None))
            .await
            .unwrap();
        assert_eq!(
            r.status(),
            StatusCode::UNAUTHORIZED,
            "{method} {uri} without token must be 401, got {}",
            r.status()
        );
        let r = app
            .clone()
            .oneshot(request(method.clone(), uri, Some("wrong-token")))
            .await
            .unwrap();
        assert_eq!(
            r.status(),
            StatusCode::UNAUTHORIZED,
            "{method} {uri} with a wrong token must be 401, got {}",
            r.status()
        );
    }
}

/// Controls (a rule that skips/suppresses something needs a near-miss case): the right token
/// passes REST and MCP, and `/v1/health` stays open without any token.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_right_token_passes_and_health_is_open() {
    let app = router().await;
    let r = app
        .clone()
        .oneshot(request(Method::GET, "/v1/memory/t/catalog", Some(TOKEN)))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK, "right token on REST must pass");
    let r = app
        .clone()
        .oneshot(request(Method::POST, "/mcp", Some(TOKEN)))
        .await
        .unwrap();
    assert_ne!(
        r.status(),
        StatusCode::UNAUTHORIZED,
        "right token on /mcp must pass the auth layer, got {}",
        r.status()
    );
    let r = app
        .oneshot(request(Method::GET, "/v1/health", None))
        .await
        .unwrap();
    assert_eq!(
        r.status(),
        StatusCode::OK,
        "/v1/health stays open without a token"
    );
}
