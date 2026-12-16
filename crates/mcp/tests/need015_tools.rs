//! NEED-015 (Opus full-codebase review 2026-12-16): the MCP surface mirrors the REST endpoints
//! that had no tool — get/delete item, related, graph-context, graph navigation (node/path/topics/
//! stats) and the code-index surface (files/facts/purge). Behaviour is exercised through the same
//! tool handlers the transport calls.

use std::{path::PathBuf, sync::Arc};

use agent_memory_core::{
    AgentMemory, MemoryService,
    config::{MemoryConfig, VectorBackendKind},
    embedder::MockEmbedder,
};
use agent_memory_mcp::tools::{
    AgentMemoryTools, DeleteItemInput, GetItemInput, RelatedInput, StoreInsightInput,
};
use rmcp::handler::server::wrapper::Parameters;

fn make_config(subdir: &str) -> MemoryConfig {
    let data_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("_tmp")
        .join(subdir);
    let _ = std::fs::remove_dir_all(&data_dir);
    std::fs::create_dir_all(&data_dir).expect("create data dir");
    MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: false,
    }
}

async fn make_tools(subdir: &str) -> AgentMemoryTools {
    let memory: Arc<dyn MemoryService> = Arc::new(
        AgentMemory::new(make_config(subdir), Box::new(MockEmbedder::new(8)))
            .await
            .expect("AgentMemory::new"),
    );
    AgentMemoryTools::new(memory, None)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn get_delete_and_related_tools_answer() {
    let tools = make_tools("mcp-need015-core").await;

    let stored = tools
        .store_insight(
            Parameters(StoreInsightInput {
                key: "need015/item".into(),
                content: "scheduler pooling cuts allocation pressure on the worker".into(),
                topic: "need015".into(),
                tags: vec![],
                scope: "topic".into(),
                importance: 0.6,
                insight_type: None,
            }),
            rmcp::model::Extensions::new(),
        )
        .await;
    assert!(
        stored.contains("\"stored\":true"),
        "store_insight: {stored}"
    );

    let got: serde_json::Value = serde_json::from_str(
        &tools
            .get_item(Parameters(GetItemInput {
                key: "need015/item".into(),
                topic: None,
            }))
            .await,
    )
    .expect("get_item JSON");
    assert_eq!(got["item"]["key"], "need015/item", "get_item: {got}");

    let missing: serde_json::Value = serde_json::from_str(
        &tools
            .get_item(Parameters(GetItemInput {
                key: "need015/nope".into(),
                topic: None,
            }))
            .await,
    )
    .expect("get_item JSON");
    assert!(
        missing["item"].is_null(),
        "missing key must be null: {missing}"
    );

    let related: serde_json::Value = serde_json::from_str(
        &tools
            .related_memory(Parameters(RelatedInput {
                topic: "need015".into(),
                query: "scheduler pooling".into(),
                k: Some(5),
            }))
            .await,
    )
    .expect("related_memory JSON");
    assert!(
        related["results"].is_array(),
        "related_memory must answer with a results array: {related}"
    );

    let deleted: serde_json::Value = serde_json::from_str(
        &tools
            .delete_item(Parameters(DeleteItemInput {
                key: "need015/item".into(),
                topic: None,
            }))
            .await,
    )
    .expect("delete_item JSON");
    assert_eq!(deleted["archived"], true, "delete_item: {deleted}");

    let after: serde_json::Value = serde_json::from_str(
        &tools
            .get_item(Parameters(GetItemInput {
                key: "need015/item".into(),
                topic: None,
            }))
            .await,
    )
    .expect("get_item JSON");
    assert!(
        after["item"].is_null(),
        "an archived item must not be returned live: {after}"
    );
}

#[cfg(feature = "entity-graph")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn graph_tools_answer() {
    use agent_memory_mcp::tools::{GraphContextInput, GraphNodeInput, GraphPathInput};

    let tools = make_tools("mcp-need015-graph").await;

    let topics: serde_json::Value = serde_json::from_str(&tools.graph_topics().await).unwrap();
    assert!(topics["count"].is_number(), "graph_topics: {topics}");

    let stats: serde_json::Value = serde_json::from_str(&tools.graph_stats().await).unwrap();
    assert!(stats["stats"].is_object(), "graph_stats: {stats}");

    let ctx: serde_json::Value = serde_json::from_str(
        &tools
            .graph_context(Parameters(GraphContextInput {
                topic: "workspace".into(),
                query: "anything".into(),
                k: None,
                scope: Some("all".into()),
            }))
            .await,
    )
    .unwrap();
    assert!(
        ctx["context"].is_object() || ctx["error"].is_string(),
        "graph_context: {ctx}"
    );
    let bad_scope: serde_json::Value = serde_json::from_str(
        &tools
            .graph_context(Parameters(GraphContextInput {
                topic: "workspace".into(),
                query: "x".into(),
                k: None,
                scope: Some("bogus".into()),
            }))
            .await,
    )
    .unwrap();
    assert!(
        bad_scope["error"].is_string(),
        "bad scope must be an error: {bad_scope}"
    );

    let node: serde_json::Value = serde_json::from_str(
        &tools
            .graph_node(Parameters(GraphNodeInput {
                name: "no such entity".into(),
                depth: None,
                limit: None,
            }))
            .await,
    )
    .unwrap();
    assert!(
        node["error"].is_string(),
        "missing node must be an error: {node}"
    );

    let path: serde_json::Value = serde_json::from_str(
        &tools
            .graph_path(Parameters(GraphPathInput {
                from: "a".into(),
                to: "b".into(),
                max_hops: None,
                max_visited: None,
            }))
            .await,
    )
    .unwrap();
    assert!(
        path["path"].is_object() || path["error"].is_string(),
        "graph_path: {path}"
    );
}

#[cfg(feature = "code-index")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn code_tools_answer() {
    use agent_memory_mcp::tools::{CodeFactsInput, CodeRepoInput};

    let tools = make_tools("mcp-need015-code").await;

    let files: serde_json::Value = serde_json::from_str(
        &tools
            .code_files(Parameters(CodeRepoInput {
                repo: "need015-repo".into(),
            }))
            .await,
    )
    .unwrap();
    assert_eq!(files["repo"], "need015-repo", "code_files: {files}");

    let bad: serde_json::Value = serde_json::from_str(
        &tools
            .code_facts(Parameters(CodeFactsInput {
                repo: "need015-repo".into(),
                updates: vec![serde_json::json!({"path": "/abs", "sha256": "x", "facts": {}})],
                deleted: vec![],
                digest: None,
            }))
            .await,
    )
    .unwrap();
    assert!(
        bad["error"].is_string(),
        "an absolute path must be refused: {bad}"
    );

    let purged: serde_json::Value = serde_json::from_str(
        &tools
            .code_purge(Parameters(CodeRepoInput {
                repo: "need015-repo".into(),
            }))
            .await,
    )
    .unwrap();
    assert_eq!(purged["repo"], "need015-repo", "code_purge: {purged}");
}
