//! spec-04 — read-side usage counters (`USAGE` table).
//!
//! The store recorded what was WRITTEN and when, and nothing about what was
//! READ. These tests pin the observation, including the guarantee that
//! recording it changes no ranking, decay or archive decision (R7) — the
//! property that makes the later "consume usage" step separately measurable.

mod test_support;

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::consolidate::ConsolidateOptions;
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::types::{
    MemoryScope, Metadata, USAGE_DAILY_INCREMENT_CAP, UsageKind, UsageRecord,
};
use chrono::Utc;

async fn make_memory(name: &str) -> AgentMemory {
    let data_dir = test_support::tmp_workspace(name);
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .unwrap()
}

fn meta(topic: &str, content_tag: &str) -> Metadata {
    Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: vec![content_tag.to_string()],
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp: Utc::now(),
        importance: 0.5_f32,
    }
}

/// R3 — only items RETURNED by the `k` cut are counted as surfaced.
///
/// A plausible implementation counts every scored candidate (before
/// `truncate(k)`), crediting items nobody was ever shown.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn surfaced_counts_only_items_returned_by_the_cut() {
    let memory = make_memory("spec04-surfaced-cut").await;
    for i in 0..5 {
        memory
            .store_insight(
                &format!("doc-{i}"),
                "scheduler pools alpha particles bravo charlie",
                meta("t", "shared"),
            )
            .await
            .unwrap();
    }

    // k = 2: exactly two items come back.
    let returned = memory.retrieve_for_topic("t", 2).await.unwrap();
    assert_eq!(returned.len(), 2, "precondition: k = 2 returns two items");
    let returned_keys: Vec<&str> = returned.iter().map(|i| i.key.as_str()).collect();

    let mut surfaced_counts = Vec::new();
    for i in 0..5 {
        let key = format!("doc-{i}");
        let rec = memory.usage_for(&key).await.unwrap();
        if returned_keys.contains(&key.as_str()) {
            let rec = rec.unwrap_or_else(|| panic!("returned item {key} must have a record"));
            assert_eq!(rec.surfaced, 1, "{key} was returned once");
            surfaced_counts.push(key);
        } else {
            assert!(
                rec.is_none(),
                "item {key} was NOT returned, so it must have NO usage record; got {rec:?}"
            );
        }
    }
    assert_eq!(
        surfaced_counts.len(),
        2,
        "exactly the two returned items counted"
    );
}

/// R4 — a direct fetch of an existing item is a read; a miss records nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn get_item_counts_a_read_but_a_miss_records_nothing() {
    let memory = make_memory("spec04-read").await;
    memory
        .store_insight("read-me", "content here", meta("t", "x"))
        .await
        .unwrap();

    let found = memory.get_item("read-me").await.unwrap();
    assert!(found.is_some(), "precondition: the item exists");

    let rec = memory.usage_for("read-me").await.unwrap().expect("record");
    assert_eq!(rec.read, 1, "one direct read");
    assert!(rec.last_read.is_some(), "last_read must be stamped");
    assert_eq!(rec.surfaced, 0, "a direct fetch is not a surfacing");

    let missing = memory.get_item("does-not-exist").await.unwrap();
    assert!(missing.is_none(), "precondition: the key is absent");
    assert!(
        memory.usage_for("does-not-exist").await.unwrap().is_none(),
        "a miss has no item to attribute usage to, so no record may be written"
    );
}

/// R5 — at most `USAGE_DAILY_INCREMENT_CAP` increments per item per day, and
/// the cap resets when the day rolls over.
///
/// This is pure logic on the record, so it is tested directly rather than by
/// driving 10 queries.
#[test]
fn increments_are_capped_per_item_per_day() {
    let mut rec = UsageRecord::default();
    const NOON: i64 = 1_800_000_000; // some fixed instant

    for i in 0..10 {
        rec.note(UsageKind::Surfaced, NOON + i);
    }
    assert_eq!(
        rec.surfaced, USAGE_DAILY_INCREMENT_CAP as u32,
        "10 surfacings in one day must cap at {USAGE_DAILY_INCREMENT_CAP}"
    );

    // The cap counts BOTH kinds together, so alternating cannot double it.
    let mut rec = UsageRecord::default();
    for _ in 0..10 {
        rec.note(UsageKind::Surfaced, NOON);
        rec.note(UsageKind::Read, NOON);
    }
    assert_eq!(
        rec.surfaced + rec.read,
        USAGE_DAILY_INCREMENT_CAP as u32,
        "the cap is shared across both kinds"
    );

    // A new day starts a fresh bucket.
    let mut rec = UsageRecord::default();
    for _ in 0..10 {
        rec.note(UsageKind::Surfaced, NOON);
    }
    assert_eq!(rec.surfaced, USAGE_DAILY_INCREMENT_CAP as u32);
    let next_day = NOON + 86_400;
    assert!(
        rec.note(UsageKind::Surfaced, next_day),
        "the increment must be allowed on a new day"
    );
    assert_eq!(
        rec.surfaced,
        USAGE_DAILY_INCREMENT_CAP as u32 + 1,
        "one more increment after the day rolled over"
    );
}

/// R5 (clock skew) — a backwards clock must not panic and must not be treated
/// as the same day as a future bucket.
#[test]
fn a_backwards_clock_starts_a_new_bucket_without_panicking() {
    let mut rec = UsageRecord::default();
    const FAR: i64 = 1_800_000_000;
    for _ in 0..10 {
        rec.note(UsageKind::Read, FAR);
    }
    // Now a timestamp a long way in the past: must be treated as a new day.
    assert!(
        rec.note(UsageKind::Read, 0),
        "a different bucket allows an increment"
    );
}

/// R6 — a flush makes the accumulated deltas durable.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn increments_survive_a_flush_and_a_reopen() {
    let data_dir = test_support::tmp_workspace("spec04-flush");
    let config = MemoryConfig {
        data_dir: data_dir.clone(),
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };

    {
        let memory = AgentMemory::new(config.clone(), Box::new(MockEmbedder::new(8)))
            .await
            .unwrap();
        memory
            .store_insight("durable", "content", meta("t", "x"))
            .await
            .unwrap();
        memory.get_item("durable").await.unwrap();
        memory.flush().await.unwrap();
    } // Drop also flushes.

    // Reopen the SAME data dir: the record must be there.
    let memory = AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .unwrap();
    let rec = memory
        .usage_for("durable")
        .await
        .unwrap()
        .expect("the read must have survived the reopen");
    assert_eq!(rec.read, 1, "the read survived flush + reopen");
}

/// R7 — THE CONTROL. Recording usage must not change ranking at all.
///
/// This is the acceptance test for a write-only part: if usage recording
/// perturbs the scores, ordering or membership, this fails.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ranking_is_identical_with_and_without_usage() {
    // Baseline: retrieve once, note the order.
    let memory = make_memory("spec04-ranking-baseline").await;
    for i in 0..6 {
        memory
            .store_insight(
                &format!("d{i}"),
                &format!("scheduler pools alpha particles variant {i}"),
                meta("t", "shared"),
            )
            .await
            .unwrap();
    }
    let first = memory.retrieve_for_topic("t", 6).await.unwrap();
    let baseline: Vec<String> = first.iter().map(|i| i.key.clone()).collect();

    // Now the same query again — which records MORE usage for the same items.
    let second = memory.retrieve_for_topic("t", 6).await.unwrap();
    let after: Vec<String> = second.iter().map(|i| i.key.clone()).collect();

    assert_eq!(
        baseline, after,
        "usage recording must not change ranking: a write-only part that reorders \
         results is a behaviour change, not an observation"
    );

    // And the counters really did move (otherwise the test above is vacuous).
    let rec = memory
        .usage_for(&baseline[0])
        .await
        .unwrap()
        .expect("record");
    assert!(
        rec.surfaced >= 2,
        "precondition: the item was surfaced twice, so the counter must have \
         moved (otherwise this control proves nothing); got {rec:?}"
    );
}

/// R9 — internal passes read through `RedbStore`, not the counted read path,
/// so consolidation must not inflate the counters.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn internal_passes_do_not_count_as_reads() {
    let memory = make_memory("spec04-internal").await;
    for i in 0..3 {
        memory
            .store_insight(
                &format!("i{i}"),
                &format!("scheduler pools alpha particles {i}"),
                meta("t", "shared"),
            )
            .await
            .unwrap();
    }

    memory
        .consolidate(ConsolidateOptions {
            disable_llm: true,
            rescore_importance: false,
            ..Default::default()
        })
        .await
        .unwrap();

    for i in 0..3 {
        let key = format!("i{i}");
        let rec = memory.usage_for(&key).await.unwrap();
        assert!(
            rec.is_none()
                || (rec.as_ref().unwrap().read == 0 && rec.as_ref().unwrap().surfaced == 0),
            "consolidation read the corpus through the store; it must not count as \
             usage; got {rec:?} for {key}"
        );
    }
}

/// N5 — no record is written for an item that was never touched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_record_is_written_for_untouched_items() {
    let memory = make_memory("spec04-untouched").await;
    for i in 0..3 {
        memory
            .store_insight(&format!("u{i}"), "content", meta("t", "x"))
            .await
            .unwrap();
    }

    memory.get_item("u1").await.unwrap();
    memory.flush().await.unwrap();

    assert!(
        memory.usage_for("u0").await.unwrap().is_none(),
        "u0 untouched"
    );
    assert!(
        memory.usage_for("u2").await.unwrap().is_none(),
        "u2 untouched"
    );
    let rec = memory.usage_for("u1").await.unwrap().expect("u1 was read");
    assert_eq!(rec.read, 1);
}

/// The `k = 0` edge: nothing is returned, so nothing may be credited — and the
/// call must not panic.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_zero_limit_credits_nothing() {
    let memory = make_memory("spec04-zero-k").await;
    memory
        .store_insight("solo", "content", meta("t", "x"))
        .await
        .unwrap();

    let none = memory.retrieve_for_topic("t", 0).await.unwrap();
    assert!(none.is_empty(), "k = 0 returns nothing");
    assert!(
        memory.usage_for("solo").await.unwrap().is_none(),
        "an item that was not returned must not be counted"
    );
}

/// A stale day bucket already at the cap and then a large jump forward: the
/// bucket must roll over rather than permanently suppressing increments.
#[test]
fn a_stale_bucket_does_not_suppress_forever() {
    let mut rec = UsageRecord {
        day_bucket: 1,
        day_increments: USAGE_DAILY_INCREMENT_CAP,
        ..Default::default()
    };
    let much_later = 86_400 * 20_000;
    assert!(rec.note(UsageKind::Surfaced, much_later));
}
