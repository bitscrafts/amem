//! Research doc #2 S1 / register C36 — write-path `type:` inference + backfill.
//!
//! The nightly lint pass re-flagged the same `MissingType` issues every
//! night (763 items at first measurement, 751 in the latest run) because
//! nothing ever WROTE a type tag: `store_insight` only adds `type:<value>`
//! when the caller passes `insight_type`, and most writers never do.
//!
//! The fix under test: `ConsolidateOptions::infer_types` runs an LLM-free
//! pass that appends a conservatively inferred `type:*` tag to untyped live
//! items and re-stores them (so `TAG_INDEX` is refreshed). It must:
//!
//!   1. type the items its rules can type (`memories_typed > 0`),
//!   2. leave genuinely untypeable items alone (undercounts, never
//!      mislabels),
//!   3. be idempotent — a second run types nothing new,
//!   4. make the typed items retrievable by their new `type:` tag, and
//!   5. run with `disable_llm` — zero LLM involvement.

mod test_support;

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::consolidate::ConsolidateOptions;
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::types::{MemoryScope, Metadata};
use chrono::Utc;

fn config(data_dir: std::path::PathBuf) -> agent_memory_core::config::MemoryConfig {
    MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    }
}

fn meta(topic: &str) -> Metadata {
    Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp: Utc::now(),
        importance: 0.5,
    }
}

async fn make_memory(name: &str) -> agent_memory_core::memory::AgentMemory {
    let data_dir = test_support::tmp_workspace(name);
    let cfg = config(data_dir);
    AgentMemory::new(cfg, Box::new(MockEmbedder::new(8)))
        .await
        .expect("memory")
}

/// THE regression: untyped items get typed by the backfill, untypeable
/// items are left alone, and a second pass is a no-op (idempotence).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn backfill_types_untyped_items_and_is_idempotent() {
    let memory = make_memory("c36-backfill").await;

    // A typeable key (path segment names the kind)...
    memory
        .store_insight(
            "amem/incident/bare-invocation-created-junk-store",
            "incident content for typing",
            meta("t1"),
        )
        .await
        .expect("store typeable");
    // ...and a deliberately untypeable one (no type word anywhere).
    memory
        .store_insight(
            "turbovec/rust-vector-index",
            "untypeable content",
            meta("t1"),
        )
        .await
        .expect("store untypeable");

    let opts = ConsolidateOptions {
        infer_types: true,
        disable_llm: true,
        ..Default::default()
    };
    let report = memory.consolidate(opts).await.expect("first pass");

    assert_eq!(
        report.memories_typed, 1,
        "exactly the typeable item must be typed (undercount, never mislabel)"
    );

    // Idempotence: the second pass finds nothing untyped-and-typeable left.
    let opts2 = ConsolidateOptions {
        infer_types: true,
        disable_llm: true,
        ..Default::default()
    };
    let report2 = memory.consolidate(opts2).await.expect("second pass");
    assert_eq!(
        report2.memories_typed, 0,
        "a second backfill over an unchanged corpus must be a no-op"
    );

    // The typed item is retrievable by its new tag (TAG_INDEX refreshed).
    let hits = memory
        .retrieve_by_tag("type:incident", 100)
        .await
        .expect("retrieve by inferred tag");
    assert_eq!(hits.len(), 1, "the backfilled tag must be indexed");
    assert_eq!(
        hits[0].key,
        "amem/incident/bare-invocation-created-junk-store"
    );
}

/// Default-off: with `infer_types` absent, nothing is written and the
/// report's counter stays zero — existing behaviour unchanged (R7-style
/// backwards compatibility, same policy as `rescore_importance`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn backfill_is_opt_in() {
    let memory = make_memory("c36-opt-in").await;
    memory
        .store_insight(
            "amem/incident/some-incident",
            "incident content",
            meta("t2"),
        )
        .await
        .expect("store");

    let report = memory
        .consolidate(ConsolidateOptions {
            disable_llm: true,
            ..Default::default()
        })
        .await
        .expect("consolidate");

    assert_eq!(report.memories_typed, 0, "default must not type anything");
}

/// The rules are conservative: an item whose tags name a type wins over
/// path segments, and an untagged item with no type word stays untyped —
/// so `memories_typed` never mislabels.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tag_evidence_outranks_key_segments() {
    let memory = make_memory("c36-precision").await;
    // Key says "specs" but the tag says "paper" — the TAG is more specific
    // evidence about the item's nature; rule 1 outranks rule 2.
    memory
        .store_insight("workspace/specs/01-some-spec", "paper-like content", {
            let mut m = meta("t3");
            m.tags = vec!["paper".into()];
            m
        })
        .await
        .expect("store");

    let opts = ConsolidateOptions {
        infer_types: true,
        disable_llm: true,
        ..Default::default()
    };
    let report = memory.consolidate(opts).await.expect("consolidate");

    assert_eq!(report.memories_typed, 1, "the item is typeable");
    let item = memory
        .retrieve_by_tag("type:paper", 100)
        .await
        .expect("retrieve");
    assert_eq!(
        item.len(),
        1,
        "the TAG must win over the key path: type:paper, not type:spec"
    );
}

/// spec-02 R5: topic `amem-hold` is excluded when the corpus snapshot is
/// built, so hold items never enter ANY lane. Observable here:
///   * the lint pass (Step 0) must not flag the hold item — it is stored in
///     the OLD (pre-R5a) tag shape, with no `type:` tag, so if it entered
///     the corpus the C36 `missing_type` lint WOULD fire on it — and
///   * the conflict scan must not evaluate it, even though its content is
///     adversarial to the live item's (a hold item is a record about a
///     conflict, not a party to one).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hold_topic_is_excluded_from_the_corpus() {
    let memory = make_memory("c38-hold-excluded").await;

    // One live item, tagged cleanly (so its own lint state is not what this
    // test asserts on).
    memory
        .store_insight("c5/live-item", "pooling scheduler alpha bravo", {
            let mut m = meta("c5-topic");
            m.tags = vec!["type:insight".into(), "pooling".into()];
            m
        })
        .await
        .expect("store live");
    // A SECOND live item in the SAME topic, contradicting the first. This is
    // what makes the conflict assertions below non-vacuous: the scan groups by
    // topic (consolidate.rs), so without it `conflicts_detected == 0` would
    // hold even on broken code (opus re-review finding #6).
    memory
        .store_insight("c5/live-item-2", "never pooling alpha", {
            let mut m = meta("c5-topic");
            m.tags = vec!["type:insight".into(), "pooling".into()];
            m
        })
        .await
        .expect("store second live item");
    // ...and one hold item in the OLD (pre-R5a) tag shape: no `type:` tag,
    // so if it entered the corpus the lint pass would flag it MissingType.
    let hold_key = "amem-hold/deadbeefcafe";
    memory
        .store_insight(hold_key, "never pooling alpha", {
            let mut m = meta(agent_memory_core::consolidate::HOLD_TOPIC);
            m.tags = vec!["conflict-hold".into(), "pair:c5/live-item".into()];
            m
        })
        .await
        .expect("store hold item");

    let report = memory
        .consolidate(ConsolidateOptions {
            disable_llm: true,
            ..Default::default()
        })
        .await
        .expect("consolidate");

    assert!(
        !report.lint_issues.iter().any(|i| i.key == hold_key),
        "the hold item must never be linted (R5: excluded from the corpus); \
         got {:?}",
        report.lint_issues
    );
    // NON-VACUOUS: the two same-topic live items ARE a candidate pair, so a
    // non-zero count here proves the scan ran; the hold item must be absent
    // from it.
    assert!(
        report.conflicts_detected > 0,
        "the two contradictory live items in one topic must be detected —          otherwise this test proves nothing about exclusion"
    );
    assert!(
        !report
            .conflict_plans
            .iter()
            .any(|p| p.key_a == hold_key || p.key_b == hold_key),
        "the hold item must never appear in a conflict pair; got {:?}",
        report
            .conflict_plans
            .iter()
            .map(|p| (p.key_a.clone(), p.key_b.clone()))
            .collect::<Vec<_>>()
    );
    // The hold item itself must survive untouched — exclusion is not deletion.
    let held = memory
        .get_item(hold_key)
        .await
        .expect("get hold item")
        .expect("the hold item must still exist after the run");
    assert_eq!(held.metadata.topic, "amem-hold");
}
