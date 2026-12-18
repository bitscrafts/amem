//! Health-identity tests for `GET /v1/health` (spec-01 Phase 2, R13b–R13d).
//!
//! The health body must announce WHICH STORE the service is serving —
//! resolved absolute data dir + live item count (derived from the live
//! store, never echoed config) + the served route mounts — and must be
//! able to tell one store from two (the pre-R13 defect: `{"status":"ok"}`
//! was byte-identical for a correct one-store deployment and the two-store
//! misconfiguration).

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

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

/// `_tmp/` subdirectory under the workspace root (test artefacts under
/// `_tmp/`, never system `/tmp` — G5; `_tmp/` is gitignored).
fn workspace_tmp(subdir: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..") // crates/
        .join("..") // workspace root
        .join("_tmp")
        .join(subdir)
}

/// Build an `AppState` backed by a real `AgentMemory` (`MockEmbedder`,
/// HNSW) at `data_dir`; the directory is cleaned and recreated first so
/// tests are hermetic.
async fn make_state_at(data_dir: PathBuf) -> AppState {
    // The /v1/health maintenance block reads the JOB state logs from AMEM_STATE_DIR (default
    // $HOME/.local/state/amem). Point it at a path that does not exist so this test binary never
    // depends on the machine's own job state (a real red job would flip `status` to degraded).
    // SAFETY (edition 2024): set_var is unsafe; every value written here is a nonexistent path
    // under this test binary's own data dir, so concurrent tests all observe available=false.
    unsafe {
        std::env::set_var("AMEM_STATE_DIR", data_dir.join("no-job-state"));
    }
    if data_dir.exists() {
        let _ = std::fs::remove_dir_all(&data_dir);
    }
    std::fs::create_dir_all(&data_dir).expect("failed to create _tmp data dir");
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
            .expect("AgentMemory::new failed"),
    );
    AppState {
        memory,
        bearer_token: None,
        entity_graph_enabled: false,
    }
}

/// Store one insight through the REST route (the real surface).
async fn store_via_rest(router: &axum::Router, topic: &str, key: &str, content: &str) {
    let body = serde_json::json!({
        "key": key,
        "content": content,
        "scope": {"type": "topic", "topic": topic},
        "tags": [],
        "importance": 0.5
    });
    let req = Request::builder()
        .method("POST")
        .uri(format!("/v1/memory/{topic}/insights"))
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_string(&body).unwrap()))
        .unwrap();
    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(
        status.is_success(),
        "POST insight failed: {status}, body: {}",
        String::from_utf8_lossy(&bytes)
    );
}

/// GET /v1/health, parsed as JSON (the endpoint must always answer 200
/// JSON — its structural contract).
async fn get_health(router: &axum::Router) -> (axum::http::StatusCode, serde_json::Value) {
    let req = Request::builder()
        .method("GET")
        .uri("/v1/health")
        .body(Body::empty())
        .unwrap();
    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "health must stay a 200 JSON object, body: {}",
        String::from_utf8_lossy(&bytes)
    );
    let json: serde_json::Value =
        serde_json::from_slice(&bytes).unwrap_or_else(|e| panic!("health body is not JSON ({e})"));
    (status, json)
}
mod part1;
