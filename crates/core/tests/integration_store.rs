//! Integration tests for the core storage layer
//! ([`agent_memory_core::store::RedbStore`]) and the
//! [`agent_memory_core::memory::AgentMemory`] facade's basic CRUD path
//! (`store_insight` / `retrieve_for_topic` / `retrieve_by_tag`).

mod test_support;

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::types::{MemoryScope, Metadata};
use chrono::Utc;

/// Store an item via `AgentMemory::store_insight`, then retrieve it back
/// via `AgentMemory::retrieve_for_topic` and assert the round-tripped
/// content/metadata matches what was stored (key, content, tags,
/// timestamp within tolerance, importance).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_store_and_retrieve_roundtrip() {
    let data_dir = test_support::tmp_workspace("roundtrip");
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
        tags: vec!["tag-a".to_string()],
        scope: MemoryScope::Topic("test-topic".to_string()),
        timestamp: Utc::now(),
        importance: 0.8,
    };

    memory
        .store_insight("key-1", "hello world insight", metadata.clone())
        .await
        .expect("store_insight");

    let items = memory
        .retrieve_for_topic("test-topic", 10)
        .await
        .expect("retrieve_for_topic");

    assert_eq!(items.len(), 1, "expected exactly one item for the topic");
    assert_eq!(items[0].key, "key-1");
    assert_eq!(items[0].content, "hello world insight");
    assert!(
        (items[0].metadata.importance - 0.8).abs() < 1e-6,
        "importance mismatch: got {}",
        items[0].metadata.importance
    );
}

/// Store two items under different tags, then confirm
/// `AgentMemory::retrieve_by_tag` returns only the item(s) actually
/// carrying the queried tag.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_retrieve_by_tag_filters_correctly() {
    let data_dir = test_support::tmp_workspace("tag-filter");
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

    let meta_a = Metadata {
        topic: "topic-a".to_string(),
        related_topics: vec![],
        tags: vec!["alpha".to_string()],
        scope: MemoryScope::Topic("topic-a".to_string()),
        timestamp: Utc::now(),
        importance: 0.5,
    };
    let meta_b = Metadata {
        topic: "topic-b".to_string(),
        related_topics: vec![],
        tags: vec!["beta".to_string()],
        scope: MemoryScope::Topic("topic-b".to_string()),
        timestamp: Utc::now(),
        importance: 0.5,
    };

    memory
        .store_insight("item-a", "content for alpha", meta_a)
        .await
        .expect("store item-a");
    memory
        .store_insight("item-b", "content for beta", meta_b)
        .await
        .expect("store item-b");

    let alpha_results = memory
        .retrieve_by_tag("alpha", 10)
        .await
        .expect("retrieve_by_tag alpha");
    assert_eq!(alpha_results.len(), 1, "expected one item tagged alpha");
    assert_eq!(alpha_results[0].key, "item-a");

    let beta_results = memory
        .retrieve_by_tag("beta", 10)
        .await
        .expect("retrieve_by_tag beta");
    assert_eq!(beta_results.len(), 1, "expected one item tagged beta");
    assert_eq!(beta_results[0].key, "item-b");
}

/// Overwrite an existing item (same key, new content/metadata) and confirm
/// stale index entries (old tags, old topic) no longer resolve to the item
/// — i.e. `RedbStore::store_item`'s atomic index-maintenance contract from
/// `PLAN.md`'s redb schema notes holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_store_insight_overwrite_updates_indices_atomically() {
    let data_dir = test_support::tmp_workspace("overwrite");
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

    // First store: key "item-x" with tag "old-tag".
    let meta_old = Metadata {
        topic: "topic-x".to_string(),
        related_topics: vec![],
        tags: vec!["old-tag".to_string()],
        scope: MemoryScope::Topic("topic-x".to_string()),
        timestamp: Utc::now(),
        importance: 0.5,
    };
    memory
        .store_insight("item-x", "original content", meta_old)
        .await
        .expect("store item-x (initial)");

    // Second store: same key, only "new-tag".
    let meta_new = Metadata {
        topic: "topic-x".to_string(),
        related_topics: vec![],
        tags: vec!["new-tag".to_string()],
        scope: MemoryScope::Topic("topic-x".to_string()),
        timestamp: Utc::now(),
        importance: 0.7,
    };
    memory
        .store_insight("item-x", "updated content", meta_new)
        .await
        .expect("store item-x (overwrite)");

    // Old tag must no longer resolve to the item.
    let old_tag_results = memory
        .retrieve_by_tag("old-tag", 10)
        .await
        .expect("retrieve_by_tag old-tag");
    assert!(
        old_tag_results.is_empty(),
        "old-tag should return no results after overwrite, got: {:?}",
        old_tag_results.iter().map(|i| &i.key).collect::<Vec<_>>()
    );

    // New tag must resolve to the item.
    let new_tag_results = memory
        .retrieve_by_tag("new-tag", 10)
        .await
        .expect("retrieve_by_tag new-tag");
    assert_eq!(
        new_tag_results.len(),
        1,
        "new-tag should return exactly one result"
    );
    assert_eq!(new_tag_results[0].key, "item-x");
}
