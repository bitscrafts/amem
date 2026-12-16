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
mod part1;
mod part2;
