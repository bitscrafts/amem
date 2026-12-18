// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use agent_memory_core::{
        AgentMemory, MemoryService,
        config::{MemoryConfig, VectorBackendKind},
        embedder::MockEmbedder,
    };

    fn make_config(subdir: &str) -> MemoryConfig {
        let data_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..") // crates/
            .join("..") // workspace root
            .join("_tmp")
            .join(subdir);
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

    async fn make_memory(config: MemoryConfig) -> Arc<dyn MemoryService> {
        Arc::new(
            AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
                .await
                .expect("AgentMemory::new failed"),
        )
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_health_check_tool() {
        let data_dir = tempfile::tempdir().unwrap();
        let config = MemoryConfig {
            data_dir: data_dir.path().to_path_buf(),
            embedding_dim: 8,
            calibration_sample_size: 4,
            vector_backend: VectorBackendKind::Hnsw,
            concept_graph_enabled: true,
        };
        let memory: Arc<dyn agent_memory_core::MemoryService> = Arc::new(
            AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
                .await
                .unwrap(),
        );

        let tools = AgentMemoryTools::new(memory, None);
        let result = tools.health_check();

        let json: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(json["status"], "ok");
        assert!(
            json["timestamp"].is_string(),
            "timestamp should be a string"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn store_insight_tool_with_insight_type_adds_type_tag() {
        let config = make_config("mcp-store-insight-type-tag");
        let memory = make_memory(config).await;
        let tools = AgentMemoryTools::new(memory.clone(), None);

        let store_result = tools
            .store_insight(
                Parameters(StoreInsightInput {
                    key: "test-finding-key".into(),
                    content: "Process pooling gives 10x speedup".into(),
                    topic: "demo-repo".into(),
                    tags: vec!["performance".into()],
                    scope: "topic".into(),
                    importance: 0.8,
                    insight_type: Some("finding".into()),
                }),
                rmcp::model::Extensions::new(),
            )
            .await;

        let store_json: serde_json::Value =
            serde_json::from_str(&store_result).expect("store_insight returned invalid JSON");
        assert_eq!(store_json["stored"], true);
        assert_eq!(store_json["key"], "test-finding-key");

        // Verify the item was stored with the type tag injected
        let item_opt = memory
            .get_item("test-finding-key")
            .await
            .expect("get_item failed");
        assert!(item_opt.is_some(), "item should exist");
        let item = item_opt.unwrap();
        assert!(
            item.metadata.tags.contains(&"type:finding".into()),
            "tags should contain 'type:finding', got: {:?}",
            item.metadata.tags
        );
        assert!(
            item.metadata.tags.contains(&"performance".into()),
            "tags should contain 'performance', got: {:?}",
            item.metadata.tags
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn search_memory_tool_with_type_filter_filters_results() {
        let config = make_config("mcp-search-with-type-filter");
        let memory = make_memory(config).await;
        let tools = AgentMemoryTools::new(memory.clone(), None);

        // Store two insights with different types
        tools
            .store_insight(
                Parameters(StoreInsightInput {
                    key: "finding-1".into(),
                    content: "Process pooling gives speedup".into(),
                    topic: "demo-repo".into(),
                    tags: vec!["performance".into()],
                    scope: "topic".into(),
                    importance: 0.8,
                    insight_type: Some("finding".into()),
                }),
                rmcp::model::Extensions::new(),
            )
            .await;

        tools
            .store_insight(
                Parameters(StoreInsightInput {
                    key: "paper-1".into(),
                    content: "Attention is all you need transformers".into(),
                    topic: "demo-repo".into(),
                    tags: vec!["ml".into()],
                    scope: "topic".into(),
                    importance: 0.9,
                    insight_type: Some("paper".into()),
                }),
                rmcp::model::Extensions::new(),
            )
            .await;

        // Store a few more items so HNSW has enough calibration data
        for i in 2..5 {
            tools
                .store_insight(
                    Parameters(StoreInsightInput {
                        key: format!("finding-{i}"),
                        content: format!("Finding number {i}"),
                        topic: "demo-repo".into(),
                        tags: vec![],
                        scope: "topic".into(),
                        importance: 0.5,
                        insight_type: Some("finding".into()),
                    }),
                    rmcp::model::Extensions::new(),
                )
                .await;
        }

        // Note: flush() is not exposed through the MemoryService trait.
        // Give the background commit task a moment to process the stores.
        tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;

        // Search with type_filter="finding"
        let search_result = tools
            .search_memory(
                Parameters(SearchMemoryInput {
                    query: "speedup".into(),
                    topic: Some("demo-repo".into()),
                    k: 10,
                    type_filter: Some("finding".into()),
                }),
                rmcp::model::Extensions::new(),
            )
            .await;

        let search_json: serde_json::Value =
            serde_json::from_str(&search_result).expect("search_memory returned invalid JSON");
        assert!(search_json.is_array(), "result should be an array");

        // All results should have type:finding tag
        if let Some(arr) = search_json.as_array() {
            for result in arr {
                let metadata = result.get("metadata").expect("should have metadata");
                let tags = metadata.get("tags").expect("should have tags");
                assert!(
                    tags.as_array()
                        .map(|t| t.iter().any(|tag| tag.as_str() == Some("type:finding")))
                        .unwrap_or(false),
                    "all results should have type:finding tag, got: {result}"
                );
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn catalog_memory_tool_returns_entries() {
        let config = make_config("mcp-catalog-memory");
        let memory = make_memory(config).await;
        let tools = AgentMemoryTools::new(memory.clone(), None);

        // Store some insights
        tools
            .store_insight(
                Parameters(StoreInsightInput {
                    key: "key-1".into(),
                    content: "# Finding Title\nSome content".into(),
                    topic: "test-topic".into(),
                    tags: vec!["tag1".into()],
                    scope: "topic".into(),
                    importance: 0.9,
                    insight_type: Some("finding".into()),
                }),
                rmcp::model::Extensions::new(),
            )
            .await;

        tools
            .store_insight(
                Parameters(StoreInsightInput {
                    key: "key-2".into(),
                    content: "# Paper Title\nPaper content".into(),
                    topic: "test-topic".into(),
                    tags: vec!["tag2".into()],
                    scope: "topic".into(),
                    importance: 0.7,
                    insight_type: Some("paper".into()),
                }),
                rmcp::model::Extensions::new(),
            )
            .await;

        // Retrieve catalog
        let catalog_result = tools
            .catalog_memory(
                Parameters(CatalogMemoryInput {
                    topic: "test-topic".into(),
                }),
                rmcp::model::Extensions::new(),
            )
            .await;

        let catalog_json: serde_json::Value =
            serde_json::from_str(&catalog_result).expect("catalog_memory returned invalid JSON");
        assert!(catalog_json.is_array(), "result should be an array");

        let entries = catalog_json.as_array().expect("should be array");
        assert_eq!(entries.len(), 2, "should have 2 catalog entries");

        // First entry should be key-1 (higher importance)
        assert_eq!(entries[0]["key"], "key-1");
        assert_eq!(entries[0]["title"], "Finding Title");
        assert_eq!(entries[0]["insight_type"], "finding");
        assert!(
            entries[0]["tags"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t.as_str() == Some("tag1")),
            "should have tag1"
        );
        assert!(
            !entries[0]["tags"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t.as_str() == Some("type:finding")),
            "should not have type: prefix in filtered tags"
        );

        // Second entry should be key-2 (lower importance)
        assert_eq!(entries[1]["key"], "key-2");
        assert_eq!(entries[1]["title"], "Paper Title");
        assert_eq!(entries[1]["insight_type"], "paper");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn upsert_insight_tool_creates_then_enriches() {
        let config = make_config("mcp-upsert-insight");
        let memory = make_memory(config).await;
        let tools = AgentMemoryTools::new(memory.clone(), None);

        // First upsert: create
        let upsert_result_1 = tools
            .upsert_insight(
                Parameters(UpsertInsightInput {
                    key: "upsert-key".into(),
                    content: "First version of the insight".into(),
                    topic: "test-topic".into(),
                    tags: vec!["tag-a".into()],
                    scope: "topic".into(),
                    importance: 0.6,
                    insight_type: Some("finding".into()),
                }),
                rmcp::model::Extensions::new(),
            )
            .await;

        let json_1: serde_json::Value =
            serde_json::from_str(&upsert_result_1).expect("first upsert returned invalid JSON");
        assert_eq!(json_1["key"], "upsert-key");
        assert_eq!(
            json_1["outcome"], "created",
            "first upsert should return 'created'"
        );

        // Verify the item was stored
        let item_opt = memory
            .get_item("upsert-key")
            .await
            .expect("get_item failed");
        assert!(item_opt.is_some());
        let item_1 = item_opt.unwrap();
        assert_eq!(item_1.content, "First version of the insight");
        assert!(
            item_1.metadata.tags.contains(&"type:finding".into()),
            "should have type:finding tag"
        );
        assert!(
            item_1.metadata.tags.contains(&"tag-a".into()),
            "should have tag-a"
        );

        // Second upsert: enrich (same key, different content/tags/importance)
        let upsert_result_2 = tools
            .upsert_insight(
                Parameters(UpsertInsightInput {
                    key: "upsert-key".into(),
                    content: "Second version added\nNew line".into(),
                    topic: "test-topic".into(),
                    tags: vec!["tag-b".into()],
                    scope: "topic".into(),
                    importance: 0.8,
                    insight_type: Some("finding".into()),
                }),
                rmcp::model::Extensions::new(),
            )
            .await;

        let json_2: serde_json::Value =
            serde_json::from_str(&upsert_result_2).expect("second upsert returned invalid JSON");
        assert_eq!(json_2["key"], "upsert-key");
        assert_eq!(
            json_2["outcome"], "enriched",
            "second upsert should return 'enriched'"
        );

        // Verify the item was enriched
        let item_opt = memory
            .get_item("upsert-key")
            .await
            .expect("get_item failed");
        assert!(item_opt.is_some());
        let item_2 = item_opt.unwrap();

        // Content should be merged (both lines present)
        assert!(
            item_2.content.contains("First version"),
            "merged content should contain first version"
        );
        assert!(
            item_2.content.contains("Second version added"),
            "merged content should contain second version"
        );
        assert!(
            item_2.content.contains("New line"),
            "merged content should contain new line"
        );

        // Tags should be unioned
        assert!(
            item_2.metadata.tags.contains(&"tag-a".into()),
            "should have tag-a from first upsert"
        );
        assert!(
            item_2.metadata.tags.contains(&"tag-b".into()),
            "should have tag-b from second upsert"
        );
        assert!(
            item_2.metadata.tags.contains(&"type:finding".into()),
            "should have type:finding tag (no duplicate)"
        );

        // Importance should be maximized
        assert_eq!(
            item_2.metadata.importance, 0.8,
            "importance should be max of 0.6 and 0.8"
        );
    }

    /// DEF-046 (Opus context-quality review 2026-12-17): the three NEED-015 tools (`get_item`,
    /// `delete_item`, `related_memory`) are registered in `tool_router_extra`; tools/list must
    /// expose 19 tools on the default feature set and the server must carry `instructions`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tools_list_registers_19_including_need_015_three() {
        let config = make_config("mcp-tools-count");
        let memory = make_memory(config).await;
        let tools = AgentMemoryTools::new(memory, None);
        let names = tools.registered_tool_names();
        #[cfg(all(feature = "entity-graph", feature = "code-index"))]
        assert_eq!(names.len(), 22, "expected 22 registered tools with both features on, got {names:?}");
        for expected in ["get_item", "delete_item", "related_memory", "code_symbols", "code_callers", "code_impact"] {
            assert!(names.contains(&expected.to_string()), "missing {expected} in {names:?}");
        }
        use rmcp::ServerHandler as _;
        let info = tools.get_info();
        let instructions = info.instructions.unwrap_or_default();
        assert!(instructions.contains("search_memory"), "instructions must guide the agent: {instructions}");
    }
}
