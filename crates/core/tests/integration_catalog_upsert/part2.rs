use super::*;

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
    assert!(!report.lint_issues.is_empty(), "should detect lint issues");

    let kinds: Vec<_> = report.lint_issues.iter().map(|issue| &issue.kind).collect();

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
    assert!(
        !orphan_issues.is_empty(),
        "should have at least one Orphan issue"
    );
    // missing-type-key has tags, so it shouldn't be orphaned; only orphan-key should be
    let orphan_keys: Vec<_> = orphan_issues.iter().map(|i| i.key.clone()).collect();
    assert_eq!(orphan_keys, vec!["orphan-key".to_string()]);

    let missing_type_issues: Vec<_> = report
        .lint_issues
        .iter()
        .filter(|issue| matches!(issue.kind, LintIssueKind::MissingType))
        .collect();
    assert!(
        !missing_type_issues.is_empty(),
        "should have at least one MissingType issue"
    );
    // orphan-key has no tags, so it should be detected as MissingType too
    let missing_type_keys: Vec<_> = missing_type_issues.iter().map(|i| i.key.clone()).collect();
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
    assert!(
        !stale_issues.is_empty(),
        "should have at least one HighImportanceStale issue"
    );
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

    assert_eq!(results.len(), 3, "should return up to k=3 results");

    // All results should have type:finding tag
    for (item, _score) in &results {
        assert!(
            item.metadata.tags.contains(&"type:finding".to_string()),
            "all results should be tagged with type:finding, got tags: {:?}",
            item.metadata.tags
        );
    }
}
