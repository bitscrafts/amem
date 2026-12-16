//! Input bounds (Opus full review 2026-12-16, F04): a client-supplied `k` above the cap must be
//! refused with 400 — `k * 3` feeds tantivy's TopDocs::with_limit (2*k pre-allocated) and the HNSW
//! `ef`, and an allocation failure aborts the process. Controls assert a normal `k` still passes.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use std::sync::Arc;
use tower::ServiceExt;

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::{AgentMemory, MemoryService};
use agent_memory_server::routes::build_router;
use agent_memory_server::state::AppState;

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
        bearer_token: None,
        entity_graph_enabled: true,
    })
}

fn get(uri: &str) -> Request<Body> {
    Request::builder()
        .method(Method::GET)
        .uri(uri)
        .body(Body::empty())
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_k_is_a_400_and_a_normal_k_passes() {
    let app = router().await;
    for uri in [
        "/v1/memory/t/search?q=x&k=100000000",
        "/v1/memory/t/related?q=x&k=100000000",
        "/v1/memory/t/graph-context?q=x&k=100000000",
        "/v1/memory/t/graph-lane?q=x&k=100000000",
        "/v1/memory/t/search?q=x&k=0",
    ] {
        let r = app.clone().oneshot(get(uri)).await.unwrap();
        assert_eq!(
            r.status(),
            StatusCode::BAD_REQUEST,
            "{uri} must be 400, got {}",
            r.status()
        );
    }
    // Control: the bound allows a normal k (the hooks use 6-10).
    for uri in [
        "/v1/memory/t/search?q=x&k=10",
        "/v1/memory/t/related?q=x&k=10",
        "/v1/memory/t/graph-context?q=x&k=12",
        "/v1/memory/t/graph-lane?q=x&k=10",
    ] {
        let r = app.clone().oneshot(get(uri)).await.unwrap();
        assert_ne!(
            r.status(),
            StatusCode::BAD_REQUEST,
            "{uri} must not be refused, got {}",
            r.status()
        );
    }
}
