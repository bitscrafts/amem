//! Integration tests for the consolidation engine
//! ([`agent_memory_core::consolidate::consolidate`] and
//! [`agent_memory_core::memory::AgentMemory::consolidate`]), covering
//! decay-based archival, grace-period eviction, and near-duplicate
//! merging, per `PLAN.md`'s "Data lifecycle" row and Stage 5.

mod test_support;

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::consolidate::ConsolidateOptions;
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::types::{MemoryScope, Metadata};
use chrono::{Duration, Utc};

/// Store an item with very low `importance` and an old `timestamp` (well
/// past `ConsolidateOptions::half_life_days`), run `consolidate`, and
/// assert the item was archived (`ConsolidationReport::memories_archived
/// >= 1`) and is no longer returned by `retrieve_for_topic`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_consolidate_archives_low_importance_stale_items() {
    let data_dir = test_support::tmp_workspace("consolidate-decay");
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
    };
    let memory = AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .unwrap();

    // Store item with very old timestamp and low importance.
    let old_timestamp = Utc::now() - Duration::days(200);
    let meta = Metadata {
        topic: "test".to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic("test".to_string()),
        timestamp: old_timestamp,
        importance: 0.01_f32,
    };
    memory
        .store_insight("stale-item", "this item should be archived", meta)
        .await
        .unwrap();

    // Verify it's initially there.
    let before = memory.retrieve_for_topic("test", 10).await.unwrap();
    assert!(
        before.iter().any(|i| i.key == "stale-item"),
        "item should exist before consolidate"
    );

    // Run consolidate.
    let opts = ConsolidateOptions {
        decay_floor: 0.1,
        ..Default::default()
    };
    let report = memory.consolidate(opts).await.unwrap();
    assert!(
        report.memories_archived >= 1,
        "expected at least 1 archived; got {:?}",
        report
    );

    // Item should no longer appear in live retrieval.
    let after = memory.retrieve_for_topic("test", 10).await.unwrap();
    assert!(
        !after.iter().any(|i| i.key == "stale-item"),
        "stale item should be archived/gone"
    );
}

/// An item archived past `ConsolidateOptions::archive_grace_days` must be
/// hard-deleted on the *next* `consolidate` run (archive-before-hard-delete
/// contract from `PLAN.md`) — confirmed via
/// `ConsolidationReport::memories_hard_deleted`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_consolidate_hard_deletes_archived_items_past_grace_period() {
    let data_dir = test_support::tmp_workspace("consolidate-evict");
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
    };
    let memory = AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .unwrap();

    // Store an item first (needed before archive_item can be called).
    let meta = Metadata {
        topic: "test".to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic("test".to_string()),
        timestamp: Utc::now(),
        importance: 0.8_f32,
    };
    memory
        .store_insight("evict-item", "to be archived then evicted", meta)
        .await
        .unwrap();

    // Re-store with old timestamp and very low importance to trigger archive.
    let old = Utc::now() - Duration::days(300);
    let decay_meta = Metadata {
        topic: "test".to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic("test".to_string()),
        timestamp: old,
        importance: 0.001_f32,
    };
    memory
        .store_insight("evict-item", "to be archived then evicted", decay_meta)
        .await
        .unwrap();

    // First pass: archive it (low importance + old timestamp → decay below floor).
    // Use a large grace period so Step 4 (eviction) does NOT hard-delete on this pass.
    let archive_opts = ConsolidateOptions {
        decay_floor: 0.1,
        archive_grace_days: 999.0, // very long grace → no hard-delete on first pass
        ..Default::default()
    };
    let first_report = memory.consolidate(archive_opts).await.unwrap();
    assert!(
        first_report.memories_archived >= 1,
        "expected archive on first pass: {:?}",
        first_report
    );
    assert_eq!(
        first_report.memories_hard_deleted, 0,
        "first pass must not hard-delete (grace_days=999): {:?}",
        first_report
    );

    // Second pass with grace_days = 0 so the already-archived item is immediately eligible.
    let evict_opts = ConsolidateOptions {
        archive_grace_days: 0.0,
        ..Default::default()
    };
    let second_report = memory.consolidate(evict_opts).await.unwrap();
    assert!(
        second_report.memories_hard_deleted >= 1,
        "expected hard delete on second pass: {:?}",
        second_report
    );
}

/// Two near-duplicate items (high vector similarity, above
/// `ConsolidateOptions::merge_similarity_threshold`) must be merged into a
/// single surviving item by `consolidate`, with the loser archived
/// (`ConsolidationReport::duplicates_merged >= 1`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_consolidate_merges_near_duplicate_items() {
    let data_dir = test_support::tmp_workspace("consolidate-merge");
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
    };
    let memory = AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .unwrap();

    let topic = "orki";
    let meta_a = Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp: Utc::now(),
        importance: 0.6_f32,
    };
    let meta_b = Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp: Utc::now(),
        importance: 0.8_f32,
    };

    // Store two items with nearly identical content (same concepts, high Jaccard).
    memory
        .store_insight(
            "dup-a",
            "process pooling agent scheduling concurrency performance",
            meta_a,
        )
        .await
        .unwrap();
    memory
        .store_insight(
            "dup-b",
            "process pooling agent scheduling concurrency performance",
            meta_b,
        )
        .await
        .unwrap();

    // Run consolidate with low similarity threshold to ensure merge.
    let opts = ConsolidateOptions {
        // Lower threshold to trigger merge on Jaccard similarity.
        merge_similarity_threshold: 0.5,
        ..Default::default()
    };
    let report = memory.consolidate(opts).await.unwrap();
    assert!(
        report.duplicates_merged >= 1,
        "expected at least 1 merge; got {:?}",
        report
    );

    // Only one of the two keys should survive in live ITEMS.
    let survivors = memory.retrieve_for_topic(topic, 10).await.unwrap();
    let dup_a_alive = survivors.iter().any(|i| i.key == "dup-a");
    let dup_b_alive = survivors.iter().any(|i| i.key == "dup-b");
    assert!(
        dup_a_alive ^ dup_b_alive,
        "exactly one of dup-a, dup-b should survive; both: a={dup_a_alive} b={dup_b_alive}"
    );
}
