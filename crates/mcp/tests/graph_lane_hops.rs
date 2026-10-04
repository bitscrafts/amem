//! spec-26 R9: the `graph_lane` MCP tool accepts `hops` and labels each item
//! with `hop`/`seed_count`/`path`, plus `stats`. Out-of-range `hops` is an
//! INPUT error (`{"error": ...}`), never a fail-open empty lane — the caller
//! must learn the request itself was wrong.
//!
//! Compiled only with `entity-graph` (the tool and
//! `AgentMemory::graph_lane_retrieve_with` only exist under that feature).
//! Drives the tool handler directly through `AgentMemoryTools`, over a real
//! seeded `AgentMemory` — same construction pattern as
//! `integration_graph_lane_surface.rs`'s `seed_graph` helper on the server
//! side, so this exercises the real store -> traversal -> rank path, not a
//! hand-rolled double.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::entity_graph::GraphBuilder;
use agent_memory_core::store::RedbStore;
use agent_memory_core::types::{MemoryScope, Metadata};
use agent_memory_core::{AgentMemory, MemoryService};
use agent_memory_mcp::tools::{AgentMemoryTools, GraphLaneInput};
use rmcp::handler::server::wrapper::Parameters;

fn fresh_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("_tmp")
        .join("graph_lane_hops")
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

/// X -- N -- Y: item/x, item/y are hop-1 only from their own seed; item/n is
/// a hop-2 bridge reachable from both X and Y once `hops >= 2`.
fn seed_graph(dir: &Path) {
    let store = RedbStore::open(dir).expect("open store to seed graph");
    let mut b = GraphBuilder::new();
    b.add_item(
        "item/x",
        &[("Xray".into(), "CONCEPT".into(), "x concept".into())],
        &[],
    );
    b.add_item(
        "item/y",
        &[("Yankee".into(), "CONCEPT".into(), "y concept".into())],
        &[],
    );
    b.add_item(
        "item/n",
        &[("Nexus".into(), "CONCEPT".into(), "n bridges x and y".into())],
        &[
            ("Xray".into(), "Nexus".into(), "x relates to n".into(), 0.8),
            (
                "Nexus".into(),
                "Yankee".into(),
                "n relates to y".into(),
                0.8,
            ),
        ],
    );
    let (entities, relations, _stats) = b.finish();
    store
        .replace_entity_graph(&entities, &relations)
        .expect("seed graph");
}

async fn tools() -> AgentMemoryTools {
    let dir = fresh_dir("hops-tool");
    seed_graph(&dir);
    let concrete = AgentMemory::new(config_for(dir), Box::new(MockEmbedder::new(8)))
        .await
        .expect("AgentMemory::new");
    concrete
        .store_insight("item/x", "xray concept content", meta())
        .await
        .expect("store item/x");
    concrete
        .store_insight("item/y", "yankee concept content", meta())
        .await
        .expect("store item/y");
    concrete
        .store_insight("item/n", "nexus bridges xray and yankee", meta())
        .await
        .expect("store item/n");
    concrete.flush().await.expect("flush for visibility");
    let memory: Arc<dyn MemoryService> = Arc::new(concrete);
    AgentMemoryTools::new(memory, None)
}

/// hops=2: items carry `hop`, and the output carries `stats`. The bridge
/// item/n (unreachable at hops=1) must be present and labelled hop=2.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn multihop_graph_lane_tool_accepts_hops_and_labels_hop() {
    let tools = tools().await;

    let input = GraphLaneInput {
        query: "xray yankee".to_string(),
        k: Some(10),
        exclude_keys: None,
        hops: Some(2),
    };
    let raw = tools
        .graph_lane(Parameters(input), rmcp::model::Extensions::new())
        .await;
    let body: serde_json::Value = serde_json::from_str(&raw).expect("valid JSON: {raw}");

    assert_eq!(body["lane"], "ok", "{body}");
    assert!(body.get("stats").is_some(), "stats must be present: {body}");

    let items = body["items"].as_array().expect("items array");
    let n = items
        .iter()
        .find(|i| i["key"] == "item/n")
        .unwrap_or_else(|| panic!("hop-2 bridge item/n must be present: {body}"));
    assert_eq!(n["hop"], 2, "{n}");
    assert_eq!(n["seed_count"], 2, "{n}");
    assert!(n.get("path").is_some(), "{n}");

    // hops=9 is out of range: an INPUT error, not a fail-open empty lane.
    let bad_input = GraphLaneInput {
        query: "xray yankee".to_string(),
        k: Some(10),
        exclude_keys: None,
        hops: Some(9),
    };
    let bad_raw = tools
        .graph_lane(Parameters(bad_input), rmcp::model::Extensions::new())
        .await;
    let bad_body: serde_json::Value =
        serde_json::from_str(&bad_raw).expect("valid JSON: {bad_raw}");
    assert_eq!(
        bad_body,
        serde_json::json!({ "error": "hops must be 1..=3" }),
        "{bad_body}"
    );
}
