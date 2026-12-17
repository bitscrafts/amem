//! Integration tests for hybrid retrieval
//! ([`agent_memory_core::memory::AgentMemory::retrieve_semantic`] and
//! `retrieve_related`), exercising the fusion of BM25
//! ([`agent_memory_core::fulltext`]), vector search
//! ([`agent_memory_core::vector`]), and graph expansion
//! ([`agent_memory_core::graph`]) described in `PLAN.md`'s "Retrieval
//! fusion" row.

mod test_support;

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::types::{MemoryScope, Metadata};
use chrono::Utc;

/// Build a test `AgentMemory` with `MockEmbedder` (8-dim) and a small
/// calibration window so the HNSW index is calibrated after 4 inserts.
async fn make_memory(name: &str) -> AgentMemory {
    let data_dir = test_support::tmp_workspace(name);
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let embedder = Box::new(MockEmbedder::new(8));
    AgentMemory::new(config, embedder)
        .await
        .expect("AgentMemory::new failed")
}

/// Helper: build a minimal `Metadata` for a topic-scoped item.
fn topic_meta(topic: &str) -> Metadata {
    Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp: Utc::now(),
        importance: 0.5,
    }
}

/// Store several items with varying content, then confirm `retrieve_semantic`
/// ranks the most relevant item first when queried with its exact content.
///
/// `MockEmbedder` is deterministic: identical text produces the identical
/// vector, so the item whose content is an exact match for the query will
/// have the highest cosine similarity (distance = 0, similarity = 1.0) and
/// will also match BM25 exactly — it must rank first in the fused output.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_semantic_search_ranks_relevant_item_first() {
    let memory = make_memory("semantic-ranks-first").await;

    // Store 5 items: enough to push past the calibration threshold (4) so
    // the HNSW graph is created, plus one extra to confirm ordering.
    let items = [
        ("key-process-pooling", "process pooling agent orchestration"),
        (
            "key-neural-network",
            "neural network backpropagation gradient descent",
        ),
        (
            "key-vector-search",
            "vector similarity cosine distance embedding",
        ),
        ("key-async-runtime", "async await tokio executor runtime"),
        (
            "key-memory-decay",
            "temporal decay consolidation memory eviction",
        ),
    ];

    for (key, content) in &items {
        memory
            .store_insight(key, content, topic_meta("research"))
            .await
            .unwrap_or_else(|e| panic!("store_insight({key}) failed: {e}"));
    }

    // Phase 3: fulltext commits are batched in the background; flush for
    // deterministic read-after-write visibility before searching.
    memory.flush().await.expect("flush");

    // Query with the exact content of "key-vector-search" — that item must rank first.
    let query = "vector similarity cosine distance embedding";
    let results = memory
        .retrieve_semantic(None, query, 5)
        .await
        .expect("retrieve_semantic failed");

    assert!(
        !results.is_empty(),
        "retrieve_semantic returned no results for a populated index"
    );

    let top_key = &results[0].0.key;
    assert_eq!(
        top_key,
        "key-vector-search",
        "expected 'key-vector-search' to rank first; got '{top_key}'. \
         Full ranking: {:?}",
        results
            .iter()
            .map(|(item, s)| (&item.key, s))
            .collect::<Vec<_>>()
    );
}

/// Store two items in different topics that share a graph-adjacent
/// concept (e.g. co-occurring keywords across items), then confirm
/// `retrieve_related` surfaces the cross-topic item via graph expansion
/// even when it has low direct lexical/vector overlap with the query.
///
/// Stage 4: graph-expanded cross-topic retrieval is now implemented.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_retrieve_related_surfaces_cross_topic_item_via_graph_expansion() {
    let memory = make_memory("retrieve-related-cross-topic").await;

    memory
        .store_insight(
            "item-a",
            "process pooling agent scheduling",
            topic_meta("demo-repo-orchestration"),
        )
        .await
        .expect("store item-a");

    memory
        .store_insight(
            "item-b",
            "pooling scheduling concurrency",
            topic_meta("pi-agent-rust"),
        )
        .await
        .expect("store item-b");

    // Phase 3: flush batched fulltext/graph writes before searching.
    memory.flush().await.expect("flush");

    let results = memory
        .retrieve_related("demo-repo-orchestration", "scheduling", 5)
        .await
        .expect("retrieve_related");

    let keys: Vec<&str> = results.iter().map(|(item, _)| item.key.as_str()).collect();
    assert!(
        keys.contains(&"item-b"),
        "expected 'item-b' from a related topic in results; got: {keys:?}"
    );
}

/// Empty index: `retrieve_semantic` against a freshly-constructed
/// `AgentMemory` with no stored items must return an empty result set, not
/// an error.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_semantic_search_on_empty_index_returns_empty_not_error() {
    let memory = make_memory("semantic-empty").await;

    let results = memory
        .retrieve_semantic(None, "any query string", 5)
        .await
        .expect("retrieve_semantic on empty index must return Ok, not Err");

    assert!(
        results.is_empty(),
        "expected empty results on empty index; got {} items",
        results.len()
    );
}

/// Confirm topic-scoping: a `Global`-scoped item is visible regardless of
/// which topic is passed to `retrieve_semantic`, while a `Topic`-scoped
/// item is invisible to a different topic.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_semantic_search_topic_scoping() {
    let memory = make_memory("semantic-scope").await;

    // Items to push past the calibration threshold.
    for i in 0..4 {
        memory
            .store_insight(
                &format!("padding-{i}"),
                &format!("padding content item number {i} for calibration"),
                topic_meta("padding"),
            )
            .await
            .expect("padding store_insight");
    }

    // Global-scoped item: visible to any topic query.
    let global_meta = Metadata {
        topic: "research".to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Global,
        timestamp: Utc::now(),
        importance: 0.8,
    };
    memory
        .store_insight(
            "global-item",
            "global shared knowledge insight",
            global_meta,
        )
        .await
        .expect("store global-item");

    // Topic-scoped item: only visible to "topic-a".
    let scoped_meta = Metadata {
        topic: "topic-a".to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic("topic-a".to_string()),
        timestamp: Utc::now(),
        importance: 0.8,
    };
    memory
        .store_insight("scoped-item", "topic scoped private knowledge", scoped_meta)
        .await
        .expect("store scoped-item");

    // Phase 3: flush batched fulltext/graph writes before searching.
    memory.flush().await.expect("flush");

    // Query from "topic-a" perspective: both items should be visible.
    let results_a = memory
        .retrieve_semantic(Some("topic-a"), "knowledge insight", 10)
        .await
        .expect("retrieve_semantic topic-a");
    let keys_a: Vec<&str> = results_a.iter().map(|(i, _)| i.key.as_str()).collect();
    assert!(
        keys_a.contains(&"global-item"),
        "global-item should be visible to topic-a; keys: {keys_a:?}"
    );
    assert!(
        keys_a.contains(&"scoped-item"),
        "scoped-item should be visible to its own topic-a; keys: {keys_a:?}"
    );

    // Query from "topic-b" perspective: only global item should be visible.
    let results_b = memory
        .retrieve_semantic(Some("topic-b"), "knowledge insight", 10)
        .await
        .expect("retrieve_semantic topic-b");
    let keys_b: Vec<&str> = results_b.iter().map(|(i, _)| i.key.as_str()).collect();
    assert!(
        keys_b.contains(&"global-item"),
        "global-item should be visible to topic-b; keys: {keys_b:?}"
    );
    assert!(
        !keys_b.contains(&"scoped-item"),
        "scoped-item must NOT be visible to topic-b; keys: {keys_b:?}"
    );
}
