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
mod part1;
mod part2;
