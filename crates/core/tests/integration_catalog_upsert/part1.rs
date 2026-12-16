use super::*;

// ============================================================================
// Tests for type_tag helper
// ============================================================================

#[test]
fn test_type_tag_formats_with_prefix() {
    use agent_memory_core::types::type_tag;
    assert_eq!(type_tag("finding"), "type:finding");
    assert_eq!(type_tag("benchmark"), "type:benchmark");
    assert_eq!(type_tag("paper"), "type:paper");
}

// ============================================================================
// Tests for catalog functionality
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_catalog_extracts_title_and_type_and_strips_type_tags() {
    let data_dir = test_support::tmp_workspace("catalog-title-type");
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let embedder = Box::new(MockEmbedder::new(8));
    let memory = AgentMemory::new(config, embedder)
        .await
        .expect("AgentMemory::new");

    let metadata = Metadata {
        topic: "test-topic".to_string(),
        related_topics: vec![],
        tags: vec!["type:finding".to_string(), "rust".to_string()],
        scope: MemoryScope::Topic("test-topic".to_string()),
        timestamp: Utc::now(),
        importance: 0.8,
    };

    memory
        .store_insight("key-1", "## Finding\nX is faster than Y by 10x.", metadata)
        .await
        .expect("store_insight");

    let catalog = memory.catalog("test-topic").await.expect("catalog");

    assert_eq!(catalog.len(), 1, "expected one item in catalog");
    let entry = &catalog[0];
    assert_eq!(entry.key, "key-1");
    // Title should be the first non-empty line with '#' stripped
    assert!(
        entry.title == "Finding" || entry.title == "X is faster than Y by 10x.",
        "title was: {}",
        entry.title
    );
    assert_eq!(
        entry.insight_type,
        Some("finding".to_string()),
        "insight_type should extract 'finding' from 'type:finding' tag"
    );
    // Tags should NOT include type:* tags
    assert!(
        !entry.tags.iter().any(|t| t.starts_with("type:")),
        "type: tags should be filtered out from tags list"
    );
    assert!(entry.tags.contains(&"rust".to_string()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_catalog_sorted_by_importance_desc() {
    let data_dir = test_support::tmp_workspace("catalog-sort");
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let embedder = Box::new(MockEmbedder::new(8));
    let memory = AgentMemory::new(config, embedder)
        .await
        .expect("AgentMemory::new");

    // Store 3 items with different importances
    for (key, imp) in &[("k1", 0.3), ("k2", 0.9), ("k3", 0.6)] {
        let metadata = Metadata {
            topic: "topic-sort".to_string(),
            related_topics: vec![],
            tags: vec![],
            scope: MemoryScope::Topic("topic-sort".to_string()),
            timestamp: Utc::now(),
            importance: *imp,
        };
        memory
            .store_insight(key, &format!("Content for {}", key), metadata)
            .await
            .expect("store_insight");
    }

    let catalog = memory.catalog("topic-sort").await.expect("catalog");

    assert_eq!(catalog.len(), 3);
    // Should be sorted by importance descending: 0.9, 0.6, 0.3
    assert!(catalog[0].importance > catalog[1].importance);
    assert!(catalog[1].importance > catalog[2].importance);
    assert!((catalog[0].importance - 0.9).abs() < 0.01);
    assert!((catalog[1].importance - 0.6).abs() < 0.01);
    assert!((catalog[2].importance - 0.3).abs() < 0.01);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_catalog_includes_global_and_shared_scopes() {
    let data_dir = test_support::tmp_workspace("catalog-scopes");
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let embedder = Box::new(MockEmbedder::new(8));
    let memory = AgentMemory::new(config, embedder)
        .await
        .expect("AgentMemory::new");

    // Store a topic-scoped item
    let metadata_topic = Metadata {
        topic: "my-topic".to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic("my-topic".to_string()),
        timestamp: Utc::now(),
        importance: 0.5,
    };
    memory
        .store_insight("topic-item", "content", metadata_topic)
        .await
        .expect("store");

    // Store a global item
    let metadata_global = Metadata {
        topic: "other-topic".to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Global,
        timestamp: Utc::now(),
        importance: 0.6,
    };
    memory
        .store_insight("global-item", "content", metadata_global)
        .await
        .expect("store");

    // Store a shared item that includes my-topic
    let metadata_shared = Metadata {
        topic: "another-topic".to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Shared(vec!["my-topic".to_string()]),
        timestamp: Utc::now(),
        importance: 0.7,
    };
    memory
        .store_insight("shared-item", "content", metadata_shared)
        .await
        .expect("store");

    // Catalog for "my-topic" should include topic-scoped, global, and shared items
    let catalog = memory.catalog("my-topic").await.expect("catalog");

    let keys: Vec<String> = catalog.iter().map(|e| e.key.clone()).collect();
    assert!(
        keys.contains(&"topic-item".to_string()),
        "catalog should include topic-scoped items"
    );
    assert!(
        keys.contains(&"global-item".to_string()),
        "catalog should include global items"
    );
    assert!(
        keys.contains(&"shared-item".to_string()),
        "catalog should include shared items for this topic"
    );
}

// ============================================================================
// Tests for upsert functionality
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_upsert_creates_when_key_absent() {
    let data_dir = test_support::tmp_workspace("upsert-create");
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let embedder = Box::new(MockEmbedder::new(8));
    let memory = AgentMemory::new(config, embedder)
        .await
        .expect("AgentMemory::new");

    let metadata = Metadata {
        topic: "test-topic".to_string(),
        related_topics: vec![],
        tags: vec!["tag1".to_string()],
        scope: MemoryScope::Topic("test-topic".to_string()),
        timestamp: Utc::now(),
        importance: 0.5,
    };

    let item = agent_memory_core::types::MemoryItem {
        key: "new-key".to_string(),
        content: "new content".to_string(),
        metadata,
    };

    let outcome = memory.upsert_insight(item).await.expect("upsert");

    // Check outcome
    match outcome {
        agent_memory_core::types::UpsertOutcome::Created(key) => {
            assert_eq!(key, "new-key");
        }
        _ => panic!("expected Created outcome"),
    }

    // Verify item is retrievable
    let retrieved = memory
        .get_item("new-key")
        .await
        .expect("get_item")
        .expect("item should exist");
    assert_eq!(retrieved.content, "new content");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_upsert_enriches_merges_content_tags_importance() {
    let data_dir = test_support::tmp_workspace("upsert-enrich");
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let embedder = Box::new(MockEmbedder::new(8));
    let memory = AgentMemory::new(config, embedder)
        .await
        .expect("AgentMemory::new");

    let metadata_old = Metadata {
        topic: "test-topic".to_string(),
        related_topics: vec![],
        tags: vec!["t1".to_string()],
        scope: MemoryScope::Topic("test-topic".to_string()),
        timestamp: Utc::now(),
        importance: 0.5,
    };

    // Store original item
    memory
        .store_insight("key-x", "Original content.", metadata_old)
        .await
        .expect("store");

    // Upsert same key with new content, new tag, lower importance
    let metadata_new = Metadata {
        topic: "test-topic".to_string(),
        related_topics: vec![],
        tags: vec!["t2".to_string()],
        scope: MemoryScope::Topic("test-topic".to_string()),
        timestamp: Utc::now(),
        importance: 0.3,
    };

    let new_item = agent_memory_core::types::MemoryItem {
        key: "key-x".to_string(),
        content: "Additional info.\nMore details here.".to_string(),
        metadata: metadata_new,
    };

    let outcome = memory.upsert_insight(new_item).await.expect("upsert");

    // Check outcome is Enriched
    match outcome {
        agent_memory_core::types::UpsertOutcome::Enriched(key) => {
            assert_eq!(key, "key-x");
        }
        _ => panic!("expected Enriched outcome"),
    }

    // Verify merged content
    let retrieved = memory
        .get_item("key-x")
        .await
        .expect("get_item")
        .expect("item should exist");

    // Content should contain both old and new (each line appears once)
    assert!(retrieved.content.contains("Original content"));
    assert!(retrieved.content.contains("Additional info"));
    assert!(retrieved.content.contains("More details here"));

    // Tags should be union of old and new
    assert!(retrieved.metadata.tags.contains(&"t1".to_string()));
    assert!(retrieved.metadata.tags.contains(&"t2".to_string()));

    // Importance should be max of old and new
    assert!((retrieved.metadata.importance - 0.5).abs() < 0.01);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_upsert_enriched_item_searchable_by_new_tag() {
    let data_dir = test_support::tmp_workspace("upsert-new-tag-search");
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let embedder = Box::new(MockEmbedder::new(8));
    let memory = AgentMemory::new(config, embedder)
        .await
        .expect("AgentMemory::new");

    let metadata_old = Metadata {
        topic: "test-topic".to_string(),
        related_topics: vec![],
        tags: vec!["old-tag".to_string()],
        scope: MemoryScope::Topic("test-topic".to_string()),
        timestamp: Utc::now(),
        importance: 0.5,
    };

    // Store original item
    memory
        .store_insight("key-y", "Content.", metadata_old)
        .await
        .expect("store");

    // Upsert with new tag
    let metadata_new = Metadata {
        topic: "test-topic".to_string(),
        related_topics: vec![],
        tags: vec!["new-tag".to_string()],
        scope: MemoryScope::Topic("test-topic".to_string()),
        timestamp: Utc::now(),
        importance: 0.5,
    };

    let new_item = agent_memory_core::types::MemoryItem {
        key: "key-y".to_string(),
        content: "More content.".to_string(),
        metadata: metadata_new,
    };

    memory.upsert_insight(new_item).await.expect("upsert");

    // Retrieve by the new tag
    let items = memory
        .retrieve_by_tag("new-tag", 10)
        .await
        .expect("retrieve_by_tag");

    assert_eq!(items.len(), 1, "should find item by new tag");
    assert_eq!(items[0].key, "key-y");
}
