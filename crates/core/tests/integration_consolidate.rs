//! Integration tests for the consolidation engine
//! ([`agent_memory_core::consolidate::consolidate`] and
//! [`agent_memory_core::memory::AgentMemory::consolidate`]), covering
//! decay-based archival, grace-period eviction, and near-duplicate
//! merging, per `PLAN.md`'s "Data lifecycle" row and Stage 5.

mod test_support;

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::consolidate::{ConsolidateOptions, merge_winner_is_a};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::types::{MemoryItem, MemoryScope, Metadata};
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
        concept_graph_enabled: true,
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
        concept_graph_enabled: true,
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
    // spec-08: hard delete now happens only through condense-before-evict.
    let evict_opts = ConsolidateOptions {
        archive_grace_days: 0.0,
        evict_archived: true,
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
        concept_graph_enabled: true,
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

/// Three live items share the concept `pooling`; one of them has been
/// untouched for 40 days with low importance. With
/// `ConsolidateOptions::rescore_importance == true`, the re-scoring pass
/// must RAISE that item's importance (R4).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_rescore_raises_importance_for_recurring_item() {
    let data_dir = test_support::tmp_workspace("rescore-raises");
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let memory = AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .unwrap();

    let topic = "rescore";
    let now_meta = |importance: f32| Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp: Utc::now(),
        importance,
    };
    let old_meta = |importance: f32| Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp: Utc::now() - Duration::days(40),
        importance,
    };

    memory
        .store_insight(
            "rec-current-1",
            "worker pooling scheduler runs tasks daily",
            now_meta(0.5),
        )
        .await
        .unwrap();
    memory
        .store_insight(
            "rec-current-2",
            "worker pooling improves latency under load",
            now_meta(0.5),
        )
        .await
        .unwrap();
    memory
        .store_insight("rec-old", "pooling layer notes", old_meta(0.2))
        .await
        .unwrap();

    let opts = ConsolidateOptions {
        rescore_importance: true,
        ..Default::default()
    };
    let report = memory.consolidate(opts).await.unwrap();

    let after = memory.get_item("rec-old").await.unwrap().unwrap();
    assert!(
        after.metadata.importance > 0.2,
        "recurring item's importance must be raised by the pass; got {} (report: memories_rescored={})",
        after.metadata.importance,
        report.memories_rescored
    );
}

/// R4: the pass raises but NEVER lowers — a recurring item already at
/// high importance must come out byte-identical in importance (0.9 can
/// only be matched, not approached from above: 0.85 * score < 0.85).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_rescore_does_not_lower_importance() {
    let data_dir = test_support::tmp_workspace("rescore-not-lower");
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let memory = AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .unwrap();

    let topic = "rescore";
    let now_meta = |importance: f32| Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp: Utc::now(),
        importance,
    };
    memory
        .store_insight(
            "rec-high",
            "worker pooling scheduler runs tasks daily",
            now_meta(0.9),
        )
        .await
        .unwrap();
    memory
        .store_insight(
            "rec-peer",
            "worker pooling improves latency under load",
            now_meta(0.5),
        )
        .await
        .unwrap();

    let opts = ConsolidateOptions {
        rescore_importance: true,
        ..Default::default()
    };
    let report = memory.consolidate(opts).await.unwrap();

    let after = memory.get_item("rec-high").await.unwrap().unwrap();
    assert!(
        (after.metadata.importance - 0.9_f32).abs() < f32::EPSILON,
        "importance 0.9 must be unchanged by the pass; got {} (memories_rescored={})",
        after.metadata.importance,
        report.memories_rescored
    );
}

/// R4: re-scoring must re-store the item WITHOUT modifying
/// `metadata.timestamp` — the item's age (and with it decay and
/// query-time ranking) must stay byte-identical.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_rescore_preserves_timestamp() {
    let data_dir = test_support::tmp_workspace("rescore-timestamp");
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let memory = AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .unwrap();

    let topic = "rescore";
    let old_ts = Utc::now() - Duration::days(40);
    let old_meta = Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp: old_ts,
        importance: 0.2,
    };
    memory
        .store_insight("rec-old", "pooling layer notes", old_meta.clone())
        .await
        .unwrap();
    memory
        .store_insight(
            "rec-peer",
            "worker pooling improves latency under load",
            Metadata {
                timestamp: Utc::now(),
                importance: 0.5,
                ..old_meta.clone()
            },
        )
        .await
        .unwrap();

    let before = memory.get_item("rec-old").await.unwrap().unwrap();
    assert_eq!(before.metadata.timestamp, old_ts);

    let opts = ConsolidateOptions {
        rescore_importance: true,
        ..Default::default()
    };
    memory.consolidate(opts).await.unwrap();

    let after = memory.get_item("rec-old").await.unwrap().unwrap();
    assert_eq!(
        after.metadata.timestamp, old_ts,
        "rescoring must not falsify the item's age"
    );
}

/// R5 (acceptance test): two consecutive passes over an unchanged corpus
/// must not compound — the second pass reports no importance change. An
/// `importance += delta` implementation compounds here (0.5667 -> 1.0 on
/// the second pass); the `max(current, 0.85 * score)` rule does not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_rescore_is_idempotent() {
    let data_dir = test_support::tmp_workspace("rescore-idempotent");
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let memory = AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .unwrap();

    let topic = "rescore";
    let now_meta = |importance: f32| Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp: Utc::now(),
        importance,
    };
    let old_meta = Metadata {
        timestamp: Utc::now() - Duration::days(40),
        importance: 0.2,
        ..now_meta(0.2)
    };
    memory
        .store_insight(
            "rec-current-1",
            "worker pooling scheduler runs tasks daily",
            now_meta(0.5),
        )
        .await
        .unwrap();
    memory
        .store_insight(
            "rec-current-2",
            "worker pooling improves latency under load",
            now_meta(0.5),
        )
        .await
        .unwrap();
    memory
        .store_insight("rec-old", "pooling layer notes", old_meta)
        .await
        .unwrap();

    let opts = ConsolidateOptions {
        rescore_importance: true,
        ..Default::default()
    };
    let first = memory.consolidate(opts.clone()).await.unwrap();
    let after_first = memory.get_item("rec-old").await.unwrap().unwrap();

    let second = memory.consolidate(opts).await.unwrap();
    let after_second = memory.get_item("rec-old").await.unwrap().unwrap();

    assert_eq!(
        second.memories_rescored, 0,
        "second pass over an unchanged corpus must rescore nothing; first pass: {:?}",
        first.memories_rescored
    );
    assert_eq!(
        after_first.metadata.importance, after_second.metadata.importance,
        "second pass must not change any item's importance"
    );
}

/// R7: re-scoring is opt-in — `ConsolidateOptions::default()` leaves
/// `rescore_importance` untouched (false), so a default consolidate run
/// must leave every importance untouched and report
/// `memories_rescored == 0`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_rescore_disabled_by_default() {
    let data_dir = test_support::tmp_workspace("rescore-disabled");
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let memory = AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .unwrap();

    let topic = "rescore";
    let now_meta = |importance: f32| Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp: Utc::now(),
        importance,
    };
    memory
        .store_insight(
            "rec-current-1",
            "worker pooling scheduler runs tasks daily",
            now_meta(0.5),
        )
        .await
        .unwrap();
    memory
        .store_insight(
            "rec-current-2",
            "worker pooling improves latency under load",
            now_meta(0.5),
        )
        .await
        .unwrap();
    memory
        .store_insight(
            "rec-old",
            "pooling layer notes",
            Metadata {
                timestamp: Utc::now() - Duration::days(40),
                ..now_meta(0.2)
            },
        )
        .await
        .unwrap();

    // Default options — the rescore flag is untouched.
    let opts = ConsolidateOptions::default();
    assert!(
        !opts.rescore_importance,
        "rescore_importance must default to false"
    );

    let report = memory.consolidate(opts).await.unwrap();

    assert_eq!(
        report.memories_rescored, 0,
        "default run must not rescore anything"
    );
    let after = memory.get_item("rec-old").await.unwrap().unwrap();
    assert!(
        (after.metadata.importance - 0.2_f32).abs() < f32::EPSILON,
        "default run must not change any item's importance; got {}",
        after.metadata.importance
    );
}

// ---------------------------------------------------------------------------
// spec-03 part 1 — protected items (`pinned`) and the skip counter.
// ---------------------------------------------------------------------------

/// Build a memory with one item whose decayed importance is far below
/// `decay_floor` (importance 0.01, timestamp 300 days old → 0.01 × 0.5^(300/29.5)
/// ≈ 0.0000095 < 0.05), and return the memory plus the key.
async fn pinned_case(name: &str, tags: Vec<&str>) -> (AgentMemory, String, ConsolidateOptions) {
    let data_dir = test_support::tmp_workspace(name);
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let memory = AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .unwrap();

    let meta = Metadata {
        topic: "test".to_string(),
        related_topics: vec![],
        tags: tags.into_iter().map(|t| t.to_string()).collect(),
        scope: MemoryScope::Topic("test".to_string()),
        timestamp: Utc::now() - Duration::days(300),
        importance: 0.01_f32,
    };
    let key = "spec03-item".to_string();
    memory
        .store_insight(&key, "a stale item deep below the decay floor", meta)
        .await
        .unwrap();

    let opts = ConsolidateOptions {
        disable_llm: true,
        ..Default::default()
    };
    (memory, key, opts)
}

/// R1 (spec-03 part 1): a `pinned` item is NOT archived, however low its
/// decayed importance is, and the skip is counted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pinned_item_is_not_archived() {
    let (memory, key, opts) = pinned_case("spec03-pinned", vec!["pinned"]).await;

    let report = memory.consolidate(opts).await.unwrap();

    assert_eq!(
        report.memories_archived, 0,
        "a pinned item must never be archived by decay"
    );
    assert_eq!(
        report.memories_pinned_skipped, 1,
        "the spared archive candidate must be counted"
    );
    let still_there = memory.get_item(&key).await.unwrap();
    assert!(
        still_there.is_some(),
        "the pinned item must still be retrievable after consolidation"
    );
}

/// R2 (spec-03 part 1) — THE CONTROL. The same item WITHOUT the tag must
/// archive exactly as before. This fails if the `pinned` check is written so
/// that nothing is ever archived.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unpinned_item_archives_exactly_as_before() {
    let (memory, key, opts) = pinned_case("spec03-unpinned", vec![]).await;

    let report = memory.consolidate(opts).await.unwrap();

    assert_eq!(
        report.memories_archived, 1,
        "an unpinned item below the floor must still be archived"
    );
    assert_eq!(
        report.memories_pinned_skipped, 0,
        "nothing was spared, so nothing may be counted"
    );
    let gone = memory.get_item(&key).await.unwrap();
    assert!(
        gone.is_none(),
        "the unpinned item must be gone from the live store"
    );
}

/// R5 (spec-03 part 1): the tag is matched EXACTLY. `type:pinned` and
/// `"pinned "` (trailing space) are NOT the pin tag.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pin_matching_is_exact() {
    let (memory, _key, opts) = pinned_case("spec03-exact", vec!["type:pinned", "pinned "]).await;

    let report = memory.consolidate(opts).await.unwrap();

    assert_eq!(
        report.memories_pinned_skipped, 0,
        "`type:pinned` and `\"pinned \"` must NOT pin: only the exact tag does"
    );
    assert_eq!(
        report.memories_archived, 1,
        "an item whose tags only resemble the pin tag is archived as usual"
    );
}

/// R3 (spec-03 part 1): the counter is zero when there was no archive
/// candidate to spare — a pinned item nowhere near the floor is not an event.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pin_skip_counter_is_zero_without_candidates() {
    let data_dir = test_support::tmp_workspace("spec03-nocand");
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let memory = AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .unwrap();

    // Fresh and important: nowhere near the archive floor.
    let meta = Metadata {
        topic: "test".to_string(),
        related_topics: vec![],
        tags: vec!["pinned".to_string(), "dupe".to_string()],
        scope: MemoryScope::Topic("test".to_string()),
        timestamp: Utc::now(),
        importance: 0.9_f32,
    };
    memory
        .store_insight("spec03-healthy", "fresh and important", meta)
        .await
        .unwrap();

    let report = memory
        .consolidate(ConsolidateOptions {
            disable_llm: true,
            ..Default::default()
        })
        .await
        .unwrap();

    assert_eq!(
        report.memories_pinned_skipped, 0,
        "a pinned item that was never an archive candidate must not be counted"
    );
    assert_eq!(report.memories_archived, 0, "nothing should be archived");
}

// ---------------------------------------------------------------------------
// spec-03 part 3 — the archive grace period is honoured.
// ---------------------------------------------------------------------------

/// Build a memory holding one item that will be archived by decay, store it,
/// and return the memory so the caller can run consolidations against it.
///
/// `archive_item` stamps `archived_at: Utc::now()` with no injection path, so
/// the two-run shape below is how a grace expiry is exercised without a
/// production test hook: run 1 archives the item; run 2's cutoff is then
/// compared against an `archived_at` that is strictly in the past.
async fn memory_with_one_archivable(name: &str) -> AgentMemory {
    let data_dir = test_support::tmp_workspace(name);
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let memory = AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .unwrap();

    let meta = Metadata {
        topic: "test".to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic("test".to_string()),
        timestamp: Utc::now() - Duration::days(300),
        importance: 0.01_f32,
    };
    memory
        .store_insight("grace-item", "stale content", meta)
        .await
        .unwrap();
    memory
}

/// R4 (spec-03 part 3) — THE ACCEPTANCE TEST, both branches.
///
/// A long grace must spare the archived item; the short default must let it go.
/// Testing only the "spared" side would pass if Step 4 were deleted outright.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archive_grace_days_is_honoured() {
    // Branch 1: the production grace of 365 days spares a just-archived item.
    let memory = memory_with_one_archivable("spec03-grace-long").await;
    let first = memory
        .consolidate(ConsolidateOptions {
            disable_llm: true,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        first.memories_archived, 1,
        "run 1 must archive the stale item"
    );

    let long_grace = memory
        .consolidate(ConsolidateOptions {
            disable_llm: true,
            archive_grace_days: 365.0,
            evict_archived: true,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        long_grace.memories_hard_deleted, 0,
        "with a 365-day grace nothing may be hard-deleted"
    );

    // Branch 2: a zero grace lets the same item go — proving Step 4 runs.
    let gone = memory
        .consolidate(ConsolidateOptions {
            disable_llm: true,
            archive_grace_days: 0.0,
            evict_archived: true,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        gone.memories_hard_deleted, 1,
        "with a zero grace the archived item must be hard-deleted"
    );
}

/// R3 (spec-03 part 3): the code default stays short — do NOT raise it here.
#[test]
fn the_default_grace_stays_short() {
    assert_eq!(
        ConsolidateOptions::default().archive_grace_days,
        14.0,
        "the default grace must stay 14.0; production opts in explicitly"
    );
}

// ---------------------------------------------------------------------------
// spec-03 follow-up (opus re-review #3) — `pinned` must survive the MERGE
// lanes, not just the decay lane. Without these, a pinned item with the lower
// importance was archived by Layer 1/2 and its protection was silently lost.
// ---------------------------------------------------------------------------

/// spec-03 follow-up (opus re-review #3) — the MERGE lane's winner rule must
/// respect `pinned`, because `pinned` otherwise only guarded the decay path: a
/// pinned item with the lower importance was archived by a merge, silently
/// defeating the protection.
///
/// This calls the REAL function the merge lane uses (`merge_winner_is_a`).
/// It is not driven through `consolidate()` because a pinned item cannot be a
/// duplicate partner in practice: its own `pinned` tag adds a concept, dropping
/// the lexical Jaccard below the 0.95 default (measured 0.889).
#[test]
fn a_pinned_item_wins_a_merge_against_a_higher_importance_partner() {
    let mk = |key: &str, tags: Vec<&str>, importance: f32| MemoryItem {
        key: key.to_string(),
        content: "content".to_string(),
        metadata: Metadata {
            topic: "t".to_string(),
            related_topics: vec![],
            tags: tags.into_iter().map(|t| t.to_string()).collect(),
            scope: MemoryScope::Topic("t".to_string()),
            timestamp: Utc::now(),
            importance,
        },
    };

    let pinned_low = mk("pinned-low", vec!["pinned"], 0.1);
    let unpinned_high = mk("unpinned-high", vec![], 0.9);

    // Precondition: importance alone would lose the pinned item.
    assert!(
        unpinned_high.metadata.importance > pinned_low.metadata.importance,
        "precondition: the unpinned item must be the higher-importance one"
    );
    assert!(
        merge_winner_is_a(&pinned_low, &unpinned_high),
        "the pinned item must win the merge regardless of importance"
    );
    assert!(
        !merge_winner_is_a(&unpinned_high, &pinned_low),
        "and the unpinned item must not win against a pinned partner"
    );

    // Two unpinned items fall back to importance exactly as before.
    let low = mk("low", vec![], 0.3);
    let high = mk("high", vec![], 0.7);
    assert!(
        merge_winner_is_a(&high, &low),
        "with neither pinned, the higher-importance item wins as before"
    );
    assert!(
        !merge_winner_is_a(&low, &high),
        "with neither pinned, the lower-importance item loses as before"
    );

    // Both pinned: falls back to importance (neither is privileged).
    let both_a = mk("a", vec!["pinned"], 0.2);
    let both_b = mk("b", vec!["pinned"], 0.8);
    assert!(
        merge_winner_is_a(&both_b, &both_a),
        "both pinned -> importance decides"
    );
}

/// F03f (Opus full codebase review 2026-12-16): the decay step may archive at most
/// `max(1, floor(live * max_decay_archive_fraction))` items in one run; a second run with a larger
/// budget (or the cap disabled) archives the rest. Without the cap a decay_floor slightly off could
/// archive the entire store in one pass.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_decay_archive_is_capped_per_run() {
    let data_dir = test_support::tmp_workspace("consolidate-decay-cap");
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: false,
    };
    let memory = AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .unwrap();

    let old_timestamp = Utc::now() - Duration::days(200);
    for i in 0..20 {
        let meta = Metadata {
            topic: "cap".to_string(),
            related_topics: vec![],
            tags: vec![],
            scope: MemoryScope::Topic("cap".to_string()),
            timestamp: old_timestamp,
            importance: 0.01_f32,
        };
        // Distinct wording per item so the lexical/cosine duplicate merge does not consume them
        // before the decay step (identical bodies would merge first: 19 merges + 1 decay).
        let body = format!("stale item {i} distinct marker{i}",);
        memory
            .store_insight(&format!("cap-item-{i}"), &body, meta)
            .await
            .unwrap();
    }

    let opts = ConsolidateOptions {
        decay_floor: 0.1,
        max_decay_archive_fraction: 0.15, // budget = floor(20 * 0.15) = 3
        ..Default::default()
    };
    let first = memory.consolidate(opts).await.unwrap();
    assert_eq!(
        first.memories_archived, 3,
        "first run must archive exactly the cap (3 of 20); got {first:?}"
    );
    let live_after_first = memory.retrieve_for_topic("cap", 50).await.unwrap().len();
    assert_eq!(
        live_after_first, 17,
        "17 items must stay live after the capped run"
    );

    // Second run with the cap disabled archives the rest (explicit full sweep, fraction 0.0).
    let opts2 = ConsolidateOptions {
        decay_floor: 0.1,
        max_decay_archive_fraction: 0.0,
        ..Default::default()
    };
    let second = memory.consolidate(opts2).await.unwrap();
    assert!(
        second.memories_archived >= 17,
        "an uncapped run archives the remaining eligible items; got {second:?}"
    );
}
