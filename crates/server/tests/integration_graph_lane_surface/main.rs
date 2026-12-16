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

// ---------------------------------------------------------------------------
// spec-27: relations as retrieval targets
// ---------------------------------------------------------------------------

/// `seed_graph`'s Pi/Ollama pair plus:
///
/// - `item/rel-r`: provides ONLY the relation Pi -> Ollama "rollback of the
///   provider broke the cron run", so no entity reaches it.
/// - `item/ghost`: provides ONLY the relation Pi -> Ollama "ghost migration
///   failed silently", and is never stored (an archived/evicted key).
/// - 60 filler relations. Matching drops a term whose document frequency is
///   above 2% of all relations, so a tiny graph would drop every term and the
///   matcher could never be exercised through the route's fixed defaults.
fn seed_relation_graph(dir: &Path) {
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
    b.add_item(
        "item/rel-r",
        &[],
        &[(
            "Pi".into(),
            "Ollama".into(),
            "rollback of the provider broke the cron run".into(),
            0.8,
        )],
    );
    b.add_item(
        "item/ghost",
        &[],
        &[(
            "Pi".into(),
            "Ollama".into(),
            "ghost migration failed silently".into(),
            0.8,
        )],
    );
    let fillers: Vec<(String, String, String)> = (0..=60)
        .map(|i| {
            (
                format!("F{i:02}"),
                "CONCEPT".to_string(),
                "filler".to_string(),
            )
        })
        .collect();
    let filler_relations: Vec<(String, String, String, f64)> = (0..60)
        .map(|i| {
            (
                format!("F{i:02}"),
                format!("F{:02}", i + 1),
                format!("filler number{i}"),
                0.5,
            )
        })
        .collect();
    b.add_item("item/filler", &fillers, &filler_relations);
    let (entities, relations, _stats) = b.finish();
    store
        .replace_entity_graph(&entities, &relations)
        .expect("seed graph");
}

async fn relation_router(name: &str) -> axum::Router {
    let dir = fresh_dir(name);
    seed_relation_graph(&dir);
    let concrete = AgentMemory::new(config_for(dir), Box::new(MockEmbedder::new(8)))
        .await
        .expect("AgentMemory::new");
    for (key, content) in [
        ("item/pi-a", "pi orchestrates agents via ollama"),
        ("item/pi-b", "pi is a CLI tool"),
        ("item/rel-r", "the provider rollback broke the cron run"),
    ] {
        concrete
            .store_insight(key, content, meta())
            .await
            .expect("store item");
    }
    concrete.flush().await.expect("flush for search visibility");
    let memory: Arc<dyn MemoryService> = Arc::new(concrete);
    build_router(AppState {
        memory,
        bearer_token: None,
        entity_graph_enabled: true,
    })
}

async fn get_json(router: &axum::Router, uri: &str) -> serde_json::Value {
    let req = Request::builder()
        .method("GET")
        .uri(uri)
        .body(Body::empty())
        .unwrap();
    let resp = router.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "{uri}");
    body_json(resp).await
}

async fn get_bytes(router: &axum::Router, uri: &str) -> axum::body::Bytes {
    let req = Request::builder()
        .method("GET")
        .uri(uri)
        .body(Body::empty())
        .unwrap();
    let resp = router.clone().oneshot(req).await.unwrap();
    assert!(resp.status().is_success(), "{uri}");
    axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap()
}
mod part1;
mod part2;
