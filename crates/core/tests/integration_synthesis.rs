//! Integration tests for spec-07 memory synthesis (register C39 stage 6):
//! `AgentMemory::run_synthesis`, its interaction with `store_insight` (G6),
//! the merge guard (R12), and the `synthesise: false` no-op contract (N3).
//!
//! No `llm` feature: every [`ClusterSynthesiser`] here is an in-test mock
//! that records calls and returns scripted [`SynthesisAttempt`]s.

mod test_support;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::consolidate::ConsolidateOptions;
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::error::Error;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::synthesis::{Cluster, ClusterSynthesiser, SynthesisAttempt, SynthesisDraft};
use agent_memory_core::types::{MemoryScope, Metadata};
use async_trait::async_trait;
use chrono::{Duration, Utc};

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

async fn make_memory(name: &str) -> AgentMemory {
    let cfg = MemoryConfig {
        data_dir: test_support::tmp_workspace(name),
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    AgentMemory::new(cfg, Box::new(MockEmbedder::new(8)))
        .await
        .expect("memory")
}

fn meta(topic: &str, tags: &[&str], importance: f32, timestamp: chrono::DateTime<Utc>) -> Metadata {
    Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: tags.iter().map(|t| t.to_string()).collect(),
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp,
        importance,
    }
}

/// A word-like token (letters only) so `graph::extract_concepts`'s shape
/// filter never drops it and it clears the length >= 4 gate.
fn word(i: usize) -> String {
    const LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
    let mut n = i;
    let mut s = String::new();
    loop {
        s.push(LETTERS[n % 26] as char);
        n /= 26;
        if n == 0 {
            break;
        }
    }
    format!("{s}word")
}

/// Content long enough to clear `MIN_SYNTHESIS_CHARS` (80) but well under
/// `MAX_SYNTHESIS_CHARS` (2000), naming `label` so callers can search for it.
fn long_content(label: &str) -> String {
    format!(
        "This synthesis reports the shared generalisation across the cited items for {label}, \
         observed consistently among every member record considered in this cluster."
    )
}

// ---------------------------------------------------------------------------
// R8 — reachability
// ---------------------------------------------------------------------------

/// Always drafts a valid synthesis citing every member of whichever cluster
/// it is asked about, with content naming the cluster's concept.
struct AlwaysValidDraft {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl ClusterSynthesiser for AlwaysValidDraft {
    async fn synthesise_cluster(&self, cluster: &Cluster) -> SynthesisAttempt {
        self.calls.fetch_add(1, Ordering::SeqCst);
        SynthesisAttempt::Draft(SynthesisDraft {
            content: long_content(&cluster.concept),
            cites: cluster.members.iter().map(|m| m.key.clone()).collect(),
        })
    }
}

/// Drafts a valid synthesis whose content contains a fixed marker token, for
/// tests that need to search for the synthesis by that token.
struct MarkerDraft {
    marker: &'static str,
}

#[async_trait]
impl ClusterSynthesiser for MarkerDraft {
    async fn synthesise_cluster(&self, cluster: &Cluster) -> SynthesisAttempt {
        SynthesisAttempt::Draft(SynthesisDraft {
            content: format!(
                "This synthesis names the shared pattern {} across the cited items: {}.",
                self.marker,
                long_content(&cluster.concept)
            ),
            cites: cluster.members.iter().map(|m| m.key.clone()).collect(),
        })
    }
}

async fn store_quantizer_drift_cluster(memory: &AgentMemory) -> Vec<String> {
    let now = Utc::now();
    let mut keys = Vec::new();
    for i in 0..3 {
        let key = format!("fact/qd/{i}");
        let content = format!("quantizerdrift {} observation detail", word(i));
        memory
            .store_insight(&key, &content, meta("r8", &[], 0.5, now))
            .await
            .expect("store fact");
        keys.push(key);
    }
    keys
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_synthesis_is_reachable_through_retrieve_semantic() {
    let memory = make_memory("synth-reachable").await;
    let _keys = store_quantizer_drift_cluster(&memory).await;
    memory.flush().await.expect("flush");

    let synth = MarkerDraft {
        marker: "zqxsynthterm",
    };
    let report = memory.run_synthesis(&synth).await.expect("run_synthesis");
    assert_eq!(report.written, 1, "report: {report:?}");

    let found = memory
        .retrieve_semantic(None, "zqxsynthterm", 5)
        .await
        .expect("retrieve_semantic");
    assert!(
        found
            .iter()
            .any(|(item, _)| item.key == report.written_keys[0]),
        "synthesis key {:?} not found via retrieve_semantic: {:?}",
        report.written_keys,
        found.iter().map(|(i, _)| &i.key).collect::<Vec<_>>()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_synthesis_is_findable_from_each_source() {
    let memory = make_memory("synth-findable").await;
    let keys = store_quantizer_drift_cluster(&memory).await;
    memory.flush().await.expect("flush");

    let synth = MarkerDraft {
        marker: "zqxsynthterm2",
    };
    let report = memory.run_synthesis(&synth).await.expect("run_synthesis");
    assert_eq!(report.written, 1, "report: {report:?}");
    let synth_key = report.written_keys[0].clone();

    for source_key in &keys {
        let tag = format!("cites:{source_key}");
        let found = memory
            .retrieve_by_tag(&tag, 10)
            .await
            .expect("retrieve_by_tag");
        assert!(
            found.iter().any(|i| i.key == synth_key),
            "synthesis not findable from source {source_key} via tag {tag}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_call_budget_is_enforced_and_the_rest_deferred() {
    let memory = make_memory("synth-budget").await;
    let now = Utc::now();
    // 13 independent clusters: one per topic, so a depth-1 synthesis
    // written for one topic can never combine with another topic's to form
    // a depth-2 cluster (each topic ends up with at most one depth-1 item).
    for c in 0..13 {
        let topic = format!("budget-{c}");
        let concept = word(1000 + c);
        for m in 0..3 {
            let key = format!("{topic}/m{m}");
            let filler = word(2000 + c * 10 + m);
            let content = format!("{concept} {filler} detail");
            memory
                .store_insight(&key, &content, meta(&topic, &[], 0.5, now))
                .await
                .expect("store fact");
        }
    }
    memory.flush().await.expect("flush");

    let calls = Arc::new(AtomicUsize::new(0));
    let synth = AlwaysValidDraft {
        calls: Arc::clone(&calls),
    };
    let report = memory.run_synthesis(&synth).await.expect("run_synthesis");

    assert_eq!(report.attempted, 10, "report: {report:?}");
    assert_eq!(report.clusters_deferred, 3, "report: {report:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 10);
}

// ---------------------------------------------------------------------------
// R5 — write once
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_existing_synthesis_is_not_rewritten() {
    let memory = make_memory("synth-once").await;
    let now = Utc::now();
    let topic = "once";
    let concept = "keystableconcept";
    for i in 0..3 {
        let key = format!("{topic}/f{i}");
        let content = format!("{concept} {} filler", word(i));
        memory
            .store_insight(&key, &content, meta(topic, &[], 0.5, now))
            .await
            .expect("store fact");
    }
    memory.flush().await.expect("flush");

    let calls = Arc::new(AtomicUsize::new(0));
    let synth = AlwaysValidDraft {
        calls: Arc::clone(&calls),
    };
    let first = memory.run_synthesis(&synth).await.expect("first run");
    assert_eq!(first.written, 1, "first report: {first:?}");
    let synth_key = first.written_keys[0].clone();
    let content_after_first = memory
        .get_item(&synth_key)
        .await
        .expect("get_item")
        .expect("synthesis exists")
        .content;

    let second = memory.run_synthesis(&synth).await.expect("second run");
    assert_eq!(second.attempted, 0, "second report: {second:?}");
    assert_eq!(second.skipped_existing, 1, "second report: {second:?}");

    let content_after_second = memory
        .get_item(&synth_key)
        .await
        .expect("get_item")
        .expect("synthesis still exists")
        .content;
    assert_eq!(content_after_first, content_after_second);
}

// ---------------------------------------------------------------------------
// R3 — depth 2 uses only depth-1 syntheses
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_level_uses_only_first_level_syntheses() {
    let memory = make_memory("synth-depth2").await;
    let now = Utc::now();
    let topic = "levels";
    let concept = "sharedhigherconcept";
    let mut depth1_keys = Vec::new();
    for i in 0..3 {
        let key = format!("synthesis/{topic}/d1/leaf{i}");
        let content = format!("{concept} {} synthesis body detail", word(i));
        memory
            .store_insight(
                &key,
                &content,
                meta(topic, &["type:synthesis", "synthesis-depth:1"], 0.6, now),
            )
            .await
            .expect("store depth-1 synthesis");
        depth1_keys.push(key);
    }
    memory.flush().await.expect("flush");

    let captured: Arc<std::sync::Mutex<Vec<Cluster>>> = Arc::new(std::sync::Mutex::new(Vec::new()));

    struct Recorder {
        captured: Arc<std::sync::Mutex<Vec<Cluster>>>,
    }
    #[async_trait]
    impl ClusterSynthesiser for Recorder {
        async fn synthesise_cluster(&self, cluster: &Cluster) -> SynthesisAttempt {
            self.captured
                .lock()
                .expect("captured mutex")
                .push(cluster.clone());
            SynthesisAttempt::Declined
        }
    }
    let recorder = Recorder {
        captured: Arc::clone(&captured),
    };
    let _ = memory.run_synthesis(&recorder).await; // Declined -> Err(SynthesisFailed); not the point of this test.

    let seen = captured.lock().expect("captured mutex");
    let depth2 = seen.iter().find(|c| c.depth == 2);
    let depth2 = depth2.expect("a depth-2 cluster must have been offered to the synthesiser");
    let mut got_keys: Vec<String> = depth2.members.iter().map(|m| m.key.clone()).collect();
    got_keys.sort();
    let mut want_keys = depth1_keys.clone();
    want_keys.sort();
    assert_eq!(got_keys, want_keys);
}

// ---------------------------------------------------------------------------
// R9 — every attempt lands in exactly one counter
// ---------------------------------------------------------------------------

struct KeyedScript {
    by_topic: HashMap<String, SynthesisAttempt>,
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl ClusterSynthesiser for KeyedScript {
    async fn synthesise_cluster(&self, cluster: &Cluster) -> SynthesisAttempt {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.by_topic
            .get(&cluster.topic)
            .cloned()
            .unwrap_or(SynthesisAttempt::Declined)
    }
}

async fn store_cluster(memory: &AgentMemory, topic: &str, concept: &str) -> Vec<String> {
    let now = Utc::now();
    let mut keys = Vec::new();
    for i in 0..3 {
        let key = format!("{topic}/m{i}");
        let content = format!("{concept} {} filler detail", word(i));
        memory
            .store_insight(&key, &content, meta(topic, &[], 0.5, now))
            .await
            .expect("store fact");
        keys.push(key);
    }
    keys
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_attempt_lands_in_exactly_one_counter() {
    let memory = make_memory("synth-counters").await;

    let mut by_topic: HashMap<String, SynthesisAttempt> = HashMap::new();
    let mut member_keys: HashMap<String, Vec<String>> = HashMap::new();
    for (i, topic) in (0..8).map(|i| (i, format!("counter-{i}"))) {
        let concept = word(3000 + i);
        let keys = store_cluster(&memory, &topic, &concept).await;
        member_keys.insert(topic.clone(), keys);
    }
    memory.flush().await.expect("flush");

    let m = |t: &str| member_keys[t].clone();
    by_topic.insert(
        "counter-0".to_string(),
        SynthesisAttempt::Draft(SynthesisDraft {
            content: long_content("draft-ok-1"),
            cites: m("counter-0"),
        }),
    );
    by_topic.insert("counter-1".to_string(), SynthesisAttempt::Declined);
    by_topic.insert(
        "counter-2".to_string(),
        SynthesisAttempt::CallFailed("boom".to_string()),
    );
    by_topic.insert("counter-3".to_string(), SynthesisAttempt::Unparseable);
    by_topic.insert(
        "counter-4".to_string(),
        SynthesisAttempt::Draft(SynthesisDraft {
            content: long_content("no-cites"),
            cites: vec![],
        }),
    );
    by_topic.insert(
        "counter-5".to_string(),
        SynthesisAttempt::Draft(SynthesisDraft {
            content: long_content("outside-cite"),
            cites: {
                let mut c = m("counter-5");
                c.push("bogus-key".to_string());
                c
            },
        }),
    );
    by_topic.insert(
        "counter-6".to_string(),
        SynthesisAttempt::Draft(SynthesisDraft {
            content: "short".to_string(),
            cites: m("counter-6"),
        }),
    );
    by_topic.insert(
        "counter-7".to_string(),
        SynthesisAttempt::Draft(SynthesisDraft {
            content: long_content("draft-ok-2"),
            cites: m("counter-7"),
        }),
    );

    let calls = Arc::new(AtomicUsize::new(0));
    let synth = KeyedScript {
        by_topic,
        calls: Arc::clone(&calls),
    };
    let report = memory.run_synthesis(&synth).await.expect("run_synthesis");

    assert_eq!(report.attempted, 8, "report: {report:?}");
    assert_eq!(report.written, 2, "report: {report:?}");
    assert_eq!(report.declined, 1, "report: {report:?}");
    assert_eq!(report.call_failures, 1, "report: {report:?}");
    assert_eq!(report.unparseable, 1, "report: {report:?}");
    assert_eq!(report.rejected_citations, 2, "report: {report:?}");
    assert_eq!(report.rejected_content, 1, "report: {report:?}");
    assert_eq!(report.rejected_depth, 0, "report: {report:?}");
    assert_eq!(report.write_failures, 0, "report: {report:?}");
    assert_eq!(report.written_keys.len(), 2);

    let sum = report.written
        + report.declined
        + report.call_failures
        + report.unparseable
        + report.rejected_citations
        + report.rejected_depth
        + report.rejected_content
        + report.write_failures;
    assert_eq!(report.attempted, sum, "invariant: report={report:?}");
}

// ---------------------------------------------------------------------------
// R11 — nothing-to-do vs produced-nothing
// ---------------------------------------------------------------------------

struct AlwaysCallFailed {
    calls: Arc<AtomicUsize>,
}
#[async_trait]
impl ClusterSynthesiser for AlwaysCallFailed {
    async fn synthesise_cluster(&self, _cluster: &Cluster) -> SynthesisAttempt {
        self.calls.fetch_add(1, Ordering::SeqCst);
        SynthesisAttempt::CallFailed("boom".to_string())
    }
}

struct AlwaysDeclined {
    calls: Arc<AtomicUsize>,
}
#[async_trait]
impl ClusterSynthesiser for AlwaysDeclined {
    async fn synthesise_cluster(&self, _cluster: &Cluster) -> SynthesisAttempt {
        self.calls.fetch_add(1, Ordering::SeqCst);
        SynthesisAttempt::Declined
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attempted_but_nothing_written_is_an_error() {
    let memory = make_memory("synth-callfail").await;
    for i in 0..3 {
        store_cluster(&memory, &format!("fail-{i}"), &word(4000 + i)).await;
    }
    memory.flush().await.expect("flush");

    let calls = Arc::new(AtomicUsize::new(0));
    let synth = AlwaysCallFailed {
        calls: Arc::clone(&calls),
    };
    let err = memory
        .run_synthesis(&synth)
        .await
        .expect_err("must be an error");
    match err {
        Error::SynthesisFailed { attempted, detail } => {
            assert_eq!(attempted, 3, "detail: {detail}");
            assert!(detail.contains("call_failures=3"), "detail: {detail}");
        }
        other => panic!("expected SynthesisFailed, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_to_do_is_not_an_error() {
    let memory = make_memory("synth-nothing").await;
    // No items stored at all — no clusters possible at either depth.
    let calls = Arc::new(AtomicUsize::new(0));
    let synth = AlwaysCallFailed {
        calls: Arc::clone(&calls),
    };
    let report = memory.run_synthesis(&synth).await.expect("must be Ok");
    assert_eq!(
        report,
        agent_memory_core::synthesis::SynthesisReport::default()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn all_declined_is_an_error() {
    let memory = make_memory("synth-alldeclined").await;
    store_cluster(&memory, "declined-0", &word(5000)).await;
    store_cluster(&memory, "declined-1", &word(5001)).await;
    memory.flush().await.expect("flush");

    let calls = Arc::new(AtomicUsize::new(0));
    let synth = AlwaysDeclined {
        calls: Arc::clone(&calls),
    };
    let err = memory
        .run_synthesis(&synth)
        .await
        .expect_err("must be an error");
    assert!(matches!(err, Error::SynthesisFailed { .. }), "{err:?}");
}

// ---------------------------------------------------------------------------
// R12 — the merge guard
// ---------------------------------------------------------------------------

fn shared_big_content(seed: usize, n: usize) -> String {
    (0..n)
        .map(word)
        .map(|w| format!("{w}{seed}z"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_synthesis_is_never_merged_into_its_source() {
    let memory = make_memory("synth-guard").await;
    let now = Utc::now();
    let topic = "guarded";
    // A large shared body so the handful of extra tag-derived tokens on the
    // synthesis item cannot pull Jaccard below the default 0.95 threshold.
    let body = shared_big_content(1, 200);

    let source_key = "guarded/source";
    memory
        .store_insight(source_key, &body, meta(topic, &[], 0.5, now))
        .await
        .expect("store source");

    let synth_key = "guarded/synthesis";
    memory
        .store_insight(
            synth_key,
            &body,
            meta(
                topic,
                &[
                    "type:synthesis",
                    "synthesis-depth:1",
                    &format!("cites:{source_key}"),
                ],
                0.6,
                now,
            ),
        )
        .await
        .expect("store synthesis");
    memory.flush().await.expect("flush");

    let report = memory
        .consolidate(ConsolidateOptions::default())
        .await
        .expect("consolidate");
    assert_eq!(
        report.duplicates_merged, 0,
        "the citation pair must never merge: {report:?}"
    );
    assert!(
        report.synthesis_merge_guarded >= 1,
        "the guard must have fired: {report:?}"
    );

    let source = memory
        .get_item(source_key)
        .await
        .expect("get_item")
        .expect("source still live");
    let synth = memory
        .get_item(synth_key)
        .await
        .expect("get_item")
        .expect("synthesis still live");
    assert_eq!(source.key, source_key);
    assert!(synth.metadata.tags.contains(&format!("cites:{source_key}")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_ordinary_duplicates_still_merge() {
    let memory = make_memory("synth-guard-control").await;
    let now = Utc::now();
    let topic = "ordinary";
    let body = shared_big_content(2, 50);

    memory
        .store_insight("ordinary/a", &body, meta(topic, &[], 0.5, now))
        .await
        .expect("store a");
    memory
        .store_insight("ordinary/b", &body, meta(topic, &[], 0.6, now))
        .await
        .expect("store b");
    memory.flush().await.expect("flush");

    let report = memory
        .consolidate(ConsolidateOptions::default())
        .await
        .expect("consolidate");
    assert_eq!(
        report.duplicates_merged, 1,
        "ordinary duplicates must still merge: {report:?}"
    );
    assert_eq!(report.memories_archived, 1, "report: {report:?}");
    assert_eq!(
        report.synthesis_merge_guarded, 0,
        "the guard must not fire for an ordinary pair: {report:?}"
    );
}

// ---------------------------------------------------------------------------
// N3 — synthesise: false changes nothing
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn synthesise_off_changes_nothing() {
    let memory = make_memory("synth-off").await;
    let now = Utc::now();
    let topic = "n3";

    memory
        .store_insight(
            "n3/keep1",
            &shared_big_content(10, 30),
            meta(topic, &[], 0.8, now),
        )
        .await
        .expect("keep1");
    memory
        .store_insight(
            "n3/keep2",
            &shared_big_content(11, 30),
            meta(topic, &[], 0.8, now),
        )
        .await
        .expect("keep2");
    memory
        .store_insight(
            "n3/keep3",
            &shared_big_content(12, 30),
            meta(topic, &[], 0.8, now),
        )
        .await
        .expect("keep3");

    let dup_body = shared_big_content(13, 50);
    memory
        .store_insight("n3/dup-a", &dup_body, meta(topic, &[], 0.5, now))
        .await
        .expect("dup-a");
    memory
        .store_insight("n3/dup-b", &dup_body, meta(topic, &[], 0.7, now))
        .await
        .expect("dup-b");

    let old = now - Duration::days(200);
    memory
        .store_insight(
            "n3/stale",
            &shared_big_content(14, 30),
            meta(topic, &[], 0.001, old),
        )
        .await
        .expect("stale");

    memory.flush().await.expect("flush");

    let report = memory
        .consolidate(ConsolidateOptions::default())
        .await
        .expect("consolidate");

    assert_eq!(
        report.synthesis,
        agent_memory_core::synthesis::SynthesisReport::default(),
        "synthesise defaults to false: report.synthesis must be all-zero"
    );

    let expect_archived = ["n3/dup-a", "n3/stale"];
    let expect_live = ["n3/keep1", "n3/keep2", "n3/keep3", "n3/dup-b"];
    for key in expect_archived {
        assert!(
            memory.get_item(key).await.expect("get_item").is_none(),
            "{key} must be archived"
        );
    }
    for key in expect_live {
        assert!(
            memory.get_item(key).await.expect("get_item").is_some(),
            "{key} must still be live"
        );
    }
    assert_eq!(
        report.memories_archived, 2,
        "expected exactly {{dup-a, stale}} archived: {report:?}"
    );
}
