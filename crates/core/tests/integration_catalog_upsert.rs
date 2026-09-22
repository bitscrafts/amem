//! Integration tests for catalog, upsert, lint, and search_with_type functionality.

mod test_support;

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::types::{MemoryScope, Metadata, LintIssueKind};
use chrono::{Utc, Duration};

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
        .store_insight(
            "key-1",
            "## Finding\nX is faster than Y by 10x.",
            metadata,
        )
        .await
        .expect("store_insight");

    let catalog = memory
        .catalog("test-topic")
        .await
        .expect("catalog");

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

    let catalog = memory
        .catalog("topic-sort")
        .await
        .expect("catalog");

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
    let catalog = memory
        .catalog("my-topic")
        .await
        .expect("catalog");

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

// ============================================================================
// Tests for lint pass functionality
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_lint_flags_orphan_missing_type_and_stale() {
    let data_dir = test_support::tmp_workspace("lint-issues");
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

    // Store orphan: no tags, no related_topics, Topic scope
    let orphan_meta = Metadata {
        topic: "topic-1".to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic("topic-1".to_string()),
        timestamp: Utc::now(),
        importance: 0.5,
    };
    memory
        .store_insight("orphan-key", "orphan content", orphan_meta)
        .await
        .expect("store");

    // Store missing type: has tags but none start with "type:"
    let missing_type_meta = Metadata {
        topic: "topic-2".to_string(),
        related_topics: vec![],
        tags: vec!["some-tag".to_string()],
        scope: MemoryScope::Topic("topic-2".to_string()),
        timestamp: Utc::now(),
        importance: 0.8,
    };
    memory
        .store_insight("missing-type-key", "content", missing_type_meta)
        .await
        .expect("store");

    // Store stale high-importance: old timestamp, importance > 0.8, age > 90 days
    let stale_meta = Metadata {
        topic: "topic-3".to_string(),
        related_topics: vec![],
        tags: vec!["type:finding".to_string()],
        scope: MemoryScope::Topic("topic-3".to_string()),
        timestamp: Utc::now() - Duration::days(100),
        importance: 0.9,
    };
    memory
        .store_insight("stale-key", "old content", stale_meta)
        .await
        .expect("store");

    // Run consolidation to get lint report
    let report = memory
        .consolidate(Default::default())
        .await
        .expect("consolidate");

    // Check that lint issues were detected
    assert!(
        !report.lint_issues.is_empty(),
        "should detect lint issues"
    );

    let kinds: Vec<_> = report
        .lint_issues
        .iter()
        .map(|issue| &issue.kind)
        .collect();

    assert!(
        kinds.iter().any(|k| matches!(k, LintIssueKind::Orphan)),
        "should detect Orphan issue"
    );
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, LintIssueKind::MissingType)),
        "should detect MissingType issue"
    );
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, LintIssueKind::HighImportanceStale)),
        "should detect HighImportanceStale issue"
    );

    // Verify the keys match what we stored
    let orphan_issues: Vec<_> = report
        .lint_issues
        .iter()
        .filter(|issue| matches!(issue.kind, LintIssueKind::Orphan))
        .collect();
    assert!(!orphan_issues.is_empty(), "should have at least one Orphan issue");
    // missing-type-key has tags, so it shouldn't be orphaned; only orphan-key should be
    let orphan_keys: Vec<_> = orphan_issues.iter().map(|i| i.key.clone()).collect();
    assert_eq!(orphan_keys, vec!["orphan-key".to_string()]);

    let missing_type_issues: Vec<_> = report
        .lint_issues
        .iter()
        .filter(|issue| matches!(issue.kind, LintIssueKind::MissingType))
        .collect();
    assert!(!missing_type_issues.is_empty(), "should have at least one MissingType issue");
    // orphan-key has no tags, so it should be detected as MissingType too
    let missing_type_keys: Vec<_> = missing_type_issues
        .iter()
        .map(|i| i.key.clone())
        .collect();
    assert!(
        missing_type_keys.contains(&"orphan-key".to_string()),
        "orphan-key should be flagged as MissingType"
    );
    assert!(
        missing_type_keys.contains(&"missing-type-key".to_string()),
        "missing-type-key should be flagged as MissingType"
    );

    let stale_issues: Vec<_> = report
        .lint_issues
        .iter()
        .filter(|issue| matches!(issue.kind, LintIssueKind::HighImportanceStale))
        .collect();
    assert!(!stale_issues.is_empty(), "should have at least one HighImportanceStale issue");
    let stale_keys: Vec<_> = stale_issues.iter().map(|i| i.key.clone()).collect();
    assert_eq!(stale_keys, vec!["stale-key".to_string()]);
}

// ============================================================================
// Tests for search_with_type functionality
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_search_with_type_filter_returns_only_typed_and_up_to_k() {
    let data_dir = test_support::tmp_workspace("search-type-filter");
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

    // Store 5 items with type:finding tag
    for i in 0..5 {
        let metadata = Metadata {
            topic: "test-topic".to_string(),
            related_topics: vec![],
            tags: vec!["type:finding".to_string()],
            scope: MemoryScope::Topic("test-topic".to_string()),
            timestamp: Utc::now(),
            importance: 0.5,
        };
        memory
            .store_insight(
                &format!("typed-{}", i),
                "This is a typed finding item.",
                metadata,
            )
            .await
            .expect("store");
    }

    // Store 5 untyped items (no type: tags) with similar content
    for i in 0..5 {
        let metadata = Metadata {
            topic: "test-topic".to_string(),
            related_topics: vec![],
            tags: vec!["unrelated-tag".to_string()],
            scope: MemoryScope::Topic("test-topic".to_string()),
            timestamp: Utc::now(),
            importance: 0.5,
        };
        memory
            .store_insight(
                &format!("untyped-{}", i),
                "This is an untyped finding item.",
                metadata,
            )
            .await
            .expect("store");
    }

    // Search with type filter
    let results = memory
        .search_with_type("finding", "test-topic", 3, Some("finding".to_string()))
        .await
        .expect("search_with_type");

    assert_eq!(
        results.len(),
        3,
        "should return up to k=3 results"
    );

    // All results should have type:finding tag
    for (item, _score) in &results {
        assert!(
            item.metadata.tags.contains(&"type:finding".to_string()),
            "all results should be tagged with type:finding, got tags: {:?}",
            item.metadata.tags
        );
    }
}
