//! spec-08 (condense-before-evict, Part A): integration coverage for the
//! store/fulltext primitives ([`RedbStore::hard_delete_archived_unless_live`],
//! [`FulltextIndex::remove_item_if`]/[`FulltextIndex::contains_key`]) and the
//! `AgentMemory::run_eviction` runner that composes them with
//! `crate::condense`'s pure functions.
//!
//! `MockEmbedder(8)`, `concept_graph_enabled: true`, workspace `_tmp/` paths
//! via `test_support` — same conventions as every other integration test in
//! this crate.

// Same pre-existing crate-wide `result_large_err` debt suppressed at every
// other `RedbStore`/`FulltextIndex` call site (see `redb_store.rs`,
// `fulltext.rs`) — the `Error` enum is large due to redb/tantivy variants;
// boxing it is a cross-cutting fix deferred to a later stage, not this spec.
#![allow(clippy::result_large_err)]

mod test_support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use agent_memory_core::Error;
use agent_memory_core::condense::{
    CONDENSED_FROM_TAG_PREFIX, CONDENSED_TYPE_TAG, EvictionReport, build_condensation,
    condensed_key, is_condensation,
};
use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::consolidate::ConsolidateOptions;
use agent_memory_core::embedder::{Embedder, MockEmbedder};
use agent_memory_core::error::Result as AmemResult;
use agent_memory_core::fulltext::FulltextIndex;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::store::{ConditionalDelete, RedbStore};
use agent_memory_core::types::{MemoryScope, Metadata};
use chrono::Utc;

const DIM: usize = 8;

fn make_metadata(tags: &[&str], importance: f32) -> Metadata {
    Metadata {
        topic: "t".to_string(),
        related_topics: vec![],
        tags: tags.iter().map(|t| t.to_string()).collect(),
        scope: MemoryScope::Topic("t".to_string()),
        timestamp: Utc::now(),
        importance,
    }
}

async fn make_memory_with_embedder(
    name: &str,
    embedder: Box<dyn Embedder>,
) -> (AgentMemory, std::path::PathBuf) {
    let data_dir = test_support::tmp_workspace(name);
    let config = MemoryConfig {
        data_dir: data_dir.clone(),
        embedding_dim: DIM,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let memory = AgentMemory::new(config, embedder)
        .await
        .expect("AgentMemory::new");
    (memory, data_dir)
}

async fn make_memory(name: &str) -> (AgentMemory, std::path::PathBuf) {
    make_memory_with_embedder(name, Box::new(MockEmbedder::new(DIM))).await
}

/// Store `key`/`content` live, then immediately archive it — the shape every
/// eviction candidate in this file starts from.
async fn store_and_archive(memory: &AgentMemory, key: &str, content: &str, tags: &[&str]) {
    memory
        .store_insight(key, content, make_metadata(tags, 0.5))
        .await
        .unwrap();
    memory.archive_item(key).await.unwrap();
}

/// A [`MockEmbedder`] wrapper that can be switched, mid-test, to fail every
/// `embed` call whose text contains `zqxfail` — lets a test arm the failure
/// AFTER setup writes (which must themselves succeed) so only the
/// eviction-triggered condensation write fails.
struct SwitchableEmbedder {
    inner: MockEmbedder,
    fail_on_zqxfail: Arc<AtomicBool>,
}

impl SwitchableEmbedder {
    fn new(dim: usize) -> (Self, Arc<AtomicBool>) {
        let flag = Arc::new(AtomicBool::new(false));
        (
            Self {
                inner: MockEmbedder::new(dim),
                fail_on_zqxfail: Arc::clone(&flag),
            },
            flag,
        )
    }
}

#[async_trait::async_trait]
impl Embedder for SwitchableEmbedder {
    async fn embed(&self, text: &str) -> AmemResult<Vec<f32>> {
        if self.fail_on_zqxfail.load(Ordering::SeqCst) && text.contains("zqxfail") {
            return Err(Error::Embedding("injected failure (zqxfail)".to_string()));
        }
        self.inner.embed(text).await
    }

    fn dimension(&self) -> usize {
        self.inner.dimension()
    }
}

// ---------------------------------------------------------------------------
// R6 / R6-A: RedbStore::hard_delete_archived_unless_live
// ---------------------------------------------------------------------------

#[test]
fn conditional_delete_refuses_a_live_key() {
    let dir = test_support::tmp_workspace("evict-conditional-delete-live");
    let store = RedbStore::open(&dir).unwrap();
    let meta = make_metadata(&[], 0.5);

    let v1 = agent_memory_core::types::MemoryItem {
        key: "k".to_string(),
        content: "v1 content".to_string(),
        metadata: meta.clone(),
    };
    store.store_item_with_vector(&v1, &[1.0, 2.0]).unwrap();
    store.archive_item("k").unwrap();

    let v2 = agent_memory_core::types::MemoryItem {
        key: "k".to_string(),
        content: "v2 content".to_string(),
        metadata: meta,
    };
    store.store_item_with_vector(&v2, &[3.0, 4.0]).unwrap();

    let outcome = store.hard_delete_archived_unless_live("k").unwrap();
    assert_eq!(outcome, ConditionalDelete::LiveKeyPresent);

    assert!(
        store.get_archived("k").unwrap().is_some(),
        "the archived envelope must be untouched"
    );
    let vectors = store.all_vectors().unwrap();
    let v = vectors
        .into_iter()
        .find(|(key, _)| key == "k")
        .map(|(_, v)| v);
    assert_eq!(v, Some(vec![3.0, 4.0]), "the LIVE v2 vector must survive");
}

#[test]
fn conditional_delete_removes_an_archived_body() {
    let dir = test_support::tmp_workspace("evict-conditional-delete-removes");
    let store = RedbStore::open(&dir).unwrap();
    let item = agent_memory_core::types::MemoryItem {
        key: "k".to_string(),
        content: "content".to_string(),
        metadata: make_metadata(&[], 0.5),
    };
    store.store_item_with_vector(&item, &[1.0, 2.0]).unwrap();
    store.archive_item("k").unwrap();

    let outcome = store.hard_delete_archived_unless_live("k").unwrap();
    assert_eq!(outcome, ConditionalDelete::Deleted);
    assert!(store.get_archived("k").unwrap().is_none());
    assert!(
        store
            .all_vectors()
            .unwrap()
            .iter()
            .all(|(key, _)| key != "k")
    );
}

#[test]
fn conditional_delete_of_an_absent_key_is_not_archived() {
    let dir = test_support::tmp_workspace("evict-conditional-delete-absent");
    let store = RedbStore::open(&dir).unwrap();
    let outcome = store.hard_delete_archived_unless_live("nope").unwrap();
    assert_eq!(outcome, ConditionalDelete::NotArchived);
}

// ---------------------------------------------------------------------------
// R7 / R7-A: FulltextIndex::contains_key / remove_item_if
// ---------------------------------------------------------------------------

#[test]
fn a_false_gate_removes_nothing() {
    let dir = test_support::tmp_workspace("evict-fulltext-false-gate");
    let idx = FulltextIndex::open_or_create(&dir).unwrap();
    idx.index_item("k", "hello world", &[]).unwrap();
    idx.commit().unwrap();
    assert!(idx.contains_key("k").unwrap());

    let removed = idx.remove_item_if("k", || Ok(false)).unwrap();
    assert!(!removed);
    idx.commit().unwrap();
    assert!(idx.contains_key("k").unwrap());
}

#[test]
fn a_true_gate_removes_the_doc() {
    let dir = test_support::tmp_workspace("evict-fulltext-true-gate");
    let idx = FulltextIndex::open_or_create(&dir).unwrap();
    idx.index_item("k", "hello world", &[]).unwrap();
    idx.commit().unwrap();
    assert!(idx.contains_key("k").unwrap());

    let removed = idx.remove_item_if("k", || Ok(true)).unwrap();
    assert!(removed);
    idx.commit().unwrap();
    assert!(!idx.contains_key("k").unwrap());
}

#[test]
fn contains_key_sees_only_committed_docs() {
    let dir = test_support::tmp_workspace("evict-fulltext-contains-key");
    let idx = FulltextIndex::open_or_create(&dir).unwrap();
    idx.index_item("k", "hello world", &[]).unwrap();
    assert!(!idx.contains_key("k").unwrap(), "not yet committed");
    idx.commit().unwrap();
    assert!(
        idx.contains_key("k").unwrap(),
        "committed and reader reloaded"
    );
}

/// R7-A (acceptance): the gate must run WHILE the writer lock is held, so a
/// concurrent write for the same key that starts only after the gate signals
/// cannot land ahead of the eventual delete. Fails if `remove_item_if` calls
/// `gate` before acquiring the lock.
#[test]
fn a_write_during_guarded_removal_survives() {
    let dir = test_support::tmp_workspace("evict-fulltext-guarded-removal-survives");
    let idx = Arc::new(FulltextIndex::open_or_create(&dir).unwrap());
    idx.index_item("k", "old content", &[]).unwrap();
    idx.commit().unwrap();
    assert!(idx.contains_key("k").unwrap());

    let (signal_tx, signal_rx) = std::sync::mpsc::channel::<()>();
    let idx_a = Arc::clone(&idx);
    let handle_a = std::thread::spawn(move || {
        idx_a
            .remove_item_if("k", || {
                signal_tx.send(()).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(300));
                Ok(true)
            })
            .unwrap()
    });

    signal_rx.recv().unwrap();
    let idx_b = Arc::clone(&idx);
    let handle_b = std::thread::spawn(move || {
        idx_b.index_item("k", "fresh content", &[]).unwrap();
    });

    let removed = handle_a.join().unwrap();
    handle_b.join().unwrap();
    assert!(removed, "the gate returned true, so delete_term was issued");
    idx.commit().unwrap();

    assert!(
        idx.contains_key("k").unwrap(),
        "fails if the gate ran outside the writer lock: thread B's add would \
         have been queued (and then wrongly removed) before thread A's delete"
    );
}

// ---------------------------------------------------------------------------
// R8 / R8-A: AgentMemory::run_eviction
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_evicted_item_is_reachable_through_its_condensation() {
    let (memory, _dir) = make_memory("evict-reachable").await;
    let content = "zqxcondensetoken appears near the start of this body so it survives truncation";
    store_and_archive(&memory, "orig/reach", content, &[]).await;

    let report = memory.run_eviction(0.0).await.unwrap();
    assert_eq!(report.evicted, 1, "{report:?}");
    assert!(memory.get_archived("orig/reach").await.unwrap().is_none());

    let results = memory
        .retrieve_semantic(None, "zqxcondensetoken", 5)
        .await
        .unwrap();
    let found = results
        .iter()
        .find(|(item, _)| item.key == "condensed/orig/reach")
        .expect("the condensation must be retrievable — fails if written via store.store_item");
    assert!(is_condensation(&found.0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_live_key_is_never_unindexed_by_eviction() {
    let (memory, data_dir) = make_memory("evict-live-key-safe").await;
    store_and_archive(&memory, "k", "zqxold body", &[]).await;
    memory
        .store_insight("k", "zqxlivetoken body", make_metadata(&[], 0.5))
        .await
        .unwrap();

    let report = memory.run_eviction(0.0).await.unwrap();
    assert_eq!(report.skipped_live_key, 1, "{report:?}");
    assert_eq!(report.evicted, 0, "{report:?}");
    assert!(memory.get_archived("k").await.unwrap().is_some());

    let results = memory
        .retrieve_semantic(None, "zqxlivetoken", 5)
        .await
        .unwrap();
    assert!(results.iter().any(|(item, _)| item.key == "k"));

    drop(memory);
    let fulltext = FulltextIndex::open_or_create(&data_dir).unwrap();
    assert!(fulltext.contains_key("k").unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_evicted_key_leaves_no_bm25_ghost() {
    let (memory, data_dir) = make_memory("evict-no-ghost").await;
    store_and_archive(&memory, "orig/ghost", "zqxghosttoken body content", &[]).await;
    let report = memory.run_eviction(0.0).await.unwrap();
    assert_eq!(report.evicted, 1, "{report:?}");
    drop(memory);

    let fulltext = FulltextIndex::open_or_create(&data_dir).unwrap();
    assert!(!fulltext.contains_key("orig/ghost").unwrap());
    assert!(fulltext.contains_key("condensed/orig/ghost").unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resumed_eviction_rewrites_and_completes() {
    let (memory, _dir) = make_memory("evict-resume").await;
    memory
        .store_insight(
            "orig/resume",
            "resumable body content",
            make_metadata(&[], 0.5),
        )
        .await
        .unwrap();
    memory.archive_item("orig/resume").await.unwrap();

    // Simulate a crash after phase 2: the condensation is already live,
    // written the same way `run_eviction` would have written it.
    let archived = memory.get_archived("orig/resume").await.unwrap().unwrap();
    let condensation = build_condensation(&archived);
    memory
        .store_insight(
            &condensation.key,
            &condensation.content,
            condensation.metadata.clone(),
        )
        .await
        .unwrap();

    let report = memory.run_eviction(0.0).await.unwrap();
    assert_eq!(report.condensations_rewritten, 1, "{report:?}");
    assert_eq!(report.condensations_written, 0, "{report:?}");
    assert_eq!(report.evicted, 1, "{report:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_eviction_budget_defers_the_rest() {
    let (memory, _dir) = make_memory("evict-budget").await;
    for i in 0..205 {
        let key = format!("orig/budget/{i:03}");
        store_and_archive(&memory, &key, &format!("body {i}"), &[]).await;
    }

    let run1 = memory.run_eviction(0.0).await.unwrap();
    assert_eq!(run1.evicted, 200, "{run1:?}");
    assert_eq!(run1.deferred, 5, "{run1:?}");

    let run2 = memory.run_eviction(0.0).await.unwrap();
    assert_eq!(run2.evicted, 5, "{run2:?}");
}

// ---------------------------------------------------------------------------
// R9: every_candidate_lands_in_exactly_one_counter
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_candidate_lands_in_exactly_one_counter() {
    let (embedder, fail_flag) = SwitchableEmbedder::new(DIM);
    let (memory, _dir) = make_memory_with_embedder("evict-invariant", Box::new(embedder)).await;

    // a: plain archived item.
    store_and_archive(&memory, "a", "plain body a", &[]).await;

    // b: archived, then live again — corrected #5's race.
    store_and_archive(&memory, "b", "plain body b", &[]).await;
    memory
        .store_insight("b", "b is live again", make_metadata(&[], 0.5))
        .await
        .unwrap();

    // m: archived, and its OWN condensation is also archived (a human
    // archived it) — SkipCondensationArchived; the condensation's own
    // archived entry is a SEPARATE candidate (SkipArchivedCondensation).
    memory
        .store_insight("m", "plain body m", make_metadata(&[], 0.5))
        .await
        .unwrap();
    memory.archive_item("m").await.unwrap();
    let archived_m = memory.get_archived("m").await.unwrap().unwrap();
    let condensation_m = build_condensation(&archived_m);
    memory
        .store_insight(
            &condensation_m.key,
            &condensation_m.content,
            condensation_m.metadata.clone(),
        )
        .await
        .unwrap();
    memory.archive_item(&condensation_m.key).await.unwrap();

    // s: archived, with a tag-less LIVE item already occupying
    // `condensed/s` — key squatting (not a condensation of s at all).
    store_and_archive(&memory, "s", "plain body s", &[]).await;
    let squat_key = condensed_key("s");
    memory
        .store_insight(
            &squat_key,
            "an unrelated live item",
            make_metadata(&[], 0.5),
        )
        .await
        .unwrap();

    // f: archived, contains zqxfail — condensation write will fail.
    store_and_archive(&memory, "f", "body containing zqxfail token", &[]).await;

    // Arm the failure AFTER every setup write above succeeded.
    fail_flag.store(true, Ordering::SeqCst);

    let report = memory.run_eviction(0.0).await.unwrap();

    assert_eq!(report.candidates, 6, "{report:?}");
    assert_eq!(report.skipped_archived_condensation, 1, "{report:?}");
    assert_eq!(report.skipped_live_key, 1, "{report:?}");
    assert_eq!(report.skipped_condensation_archived, 1, "{report:?}");
    assert_eq!(report.skipped_key_squatted, 1, "{report:?}");
    assert_eq!(report.attempted, 2, "{report:?}");
    assert_eq!(report.condense_failures, 1, "{report:?}");
    assert_eq!(report.evicted, 1, "{report:?}");

    // I1
    assert_eq!(
        report.candidates,
        report.deferred
            + report.vanished
            + report.skipped_archived_condensation
            + report.skipped_live_key
            + report.skipped_condensation_archived
            + report.skipped_key_squatted
            + report.attempted,
        "I1: {report:?}"
    );
    // I2
    assert_eq!(
        report.attempted,
        report.condense_failures
            + report.unproven
            + report.evicted
            + report.evict_live_raced
            + report.evict_not_archived
            + report.evict_failures,
        "I2: {report:?}"
    );
    // I3
    assert_eq!(
        report.condensations_written + report.condensations_rewritten,
        report.attempted - report.condense_failures,
        "I3: {report:?}"
    );
    // I4
    assert_eq!(report.evicted_keys.len(), report.evicted, "I4: {report:?}");
}

// ---------------------------------------------------------------------------
// R11 / R11-C
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_condensation_keeps_the_body_and_fails_the_run() {
    let (embedder, fail_flag) = SwitchableEmbedder::new(DIM);
    let (memory, _dir) = make_memory_with_embedder("evict-fail-run", Box::new(embedder)).await;

    store_and_archive(&memory, "orig/fail1", "body one with zqxfail token", &[]).await;
    store_and_archive(&memory, "orig/fail2", "body two with zqxfail token", &[]).await;

    fail_flag.store(true, Ordering::SeqCst);

    let err = memory.run_eviction(0.0).await.unwrap_err();
    match err {
        Error::EvictionFailed { attempted, detail } => {
            assert_eq!(attempted, 2, "{detail}");
            assert!(detail.contains("condense_failures=2"), "{detail}");
        }
        other => panic!("expected EvictionFailed, got {other:?}"),
    }

    assert!(memory.get_archived("orig/fail1").await.unwrap().is_some());
    assert!(memory.get_archived("orig/fail2").await.unwrap().is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_to_evict_is_not_an_error() {
    let (memory, _dir) = make_memory("evict-nothing").await;
    let report = memory.run_eviction(0.0).await.unwrap();
    assert_eq!(report, EvictionReport::default());
}

// ---------------------------------------------------------------------------
// R10 / R10-A: wiring through AgentMemory::consolidate
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn evict_off_by_default_even_with_zero_grace() {
    let (memory, _dir) = make_memory("evict-off-by-default").await;
    store_and_archive(&memory, "k", "body content", &[]).await;

    let report = memory
        .consolidate(ConsolidateOptions {
            archive_grace_days: 0.0,
            disable_llm: true,
            ..Default::default()
        })
        .await
        .unwrap();

    assert_eq!(report.memories_hard_deleted, 0, "{report:?}");
    assert_eq!(report.eviction, EvictionReport::default(), "{report:?}");
    assert!(memory.get_archived("k").await.unwrap().is_some());
    assert!(memory.get_item("condensed/k").await.unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consolidate_with_evict_archived_condenses_then_deletes() {
    let (memory, _dir) = make_memory("evict-consolidate-on").await;
    store_and_archive(&memory, "k", "body content", &[]).await;

    let report = memory
        .consolidate(ConsolidateOptions {
            archive_grace_days: 0.0,
            disable_llm: true,
            evict_archived: true,
            ..Default::default()
        })
        .await
        .unwrap();

    assert_eq!(report.memories_hard_deleted, 1, "{report:?}");
    assert_eq!(
        report.memories_hard_deleted, report.eviction.evicted,
        "{report:?}"
    );
}

// ---------------------------------------------------------------------------
// R12 / R12-C: condensations excluded from consolidation
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_condensation_is_never_archived_or_merged() {
    let (memory, _dir) = make_memory("evict-condensation-protected").await;

    let old_ts = Utc::now() - chrono::Duration::days(300);
    let condensation_meta = Metadata {
        topic: "t".to_string(),
        related_topics: vec![],
        tags: vec![
            CONDENSED_TYPE_TAG.to_string(),
            format!("{CONDENSED_FROM_TAG_PREFIX}orig/protected"),
        ],
        scope: MemoryScope::Topic("t".to_string()),
        timestamp: old_ts,
        importance: 0.001,
    };
    memory
        .store_insight(
            "condensed/orig/protected",
            "shared identical content here",
            condensation_meta,
        )
        .await
        .unwrap();

    memory
        .store_insight(
            "ordinary/twin",
            "shared identical content here",
            make_metadata(&[], 0.5),
        )
        .await
        .unwrap();

    let report = memory
        .consolidate(ConsolidateOptions {
            decay_floor: 0.1,
            disable_llm: true,
            ..Default::default()
        })
        .await
        .unwrap();

    assert!(report.condensations_excluded >= 1, "{report:?}");
    assert!(
        memory
            .get_item("condensed/orig/protected")
            .await
            .unwrap()
            .is_some(),
        "a condensation must never be archived or merged away by consolidation"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_forged_condensation_is_still_archived() {
    let (memory, _dir) = make_memory("evict-forged-condensation").await;

    let old_ts = Utc::now() - chrono::Duration::days(300);
    let forged_meta = Metadata {
        topic: "t".to_string(),
        related_topics: vec![],
        tags: vec![
            CONDENSED_TYPE_TAG.to_string(),
            "condensed-from:y".to_string(),
        ],
        scope: MemoryScope::Topic("t".to_string()),
        timestamp: old_ts,
        importance: 0.001,
    };
    // Key "x" does not equal `condensed_key("y") == "condensed/y"` — a
    // forged tag with the wrong key shape is not a condensation (R2
    // fail-closed), so it is NOT exempt from decay archival.
    memory
        .store_insight("x", "forged condensation body", forged_meta)
        .await
        .unwrap();

    let report = memory
        .consolidate(ConsolidateOptions {
            decay_floor: 0.1,
            disable_llm: true,
            ..Default::default()
        })
        .await
        .unwrap();

    assert!(report.memories_archived >= 1, "{report:?}");
    assert!(memory.get_item("x").await.unwrap().is_none());
    assert!(memory.get_archived("x").await.unwrap().is_some());
}
