//! spec-06 — usage-driven retention: the wired-up rows from the TDD
//! Contract that need a real `AgentMemory` (R9, R10, R11, R12) or a real
//! `RedbStore` (R1), as opposed to the pure `search::decay_inputs` unit
//! tests in `search.rs`'s own `mod tests`.

mod test_support;

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::consolidate::ConsolidateOptions;
use agent_memory_core::embedder::{Embedder, MockEmbedder};
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::store::RedbStore;
use agent_memory_core::types::{MemoryItem, MemoryScope, Metadata, UsageRecord};
use chrono::{Duration, Utc};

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

fn meta(topic: &str, timestamp: chrono::DateTime<Utc>, importance: f32) -> Metadata {
    Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp,
        importance,
    }
}

/// R1 — one read transaction, index-aligned with the input keys, `None` for
/// a key with no row (never a fabricated zero record).
#[test]
fn read_usage_batch_is_index_aligned_and_sparse() {
    let dir = test_support::tmp_workspace("spec06-r1-batch");
    let store = RedbStore::open(&dir).unwrap();

    let keys: Vec<String> = (0..5).map(|i| format!("k{i}")).collect();
    let rec1 = UsageRecord {
        surfaced: 2,
        read: 1,
        last_surfaced: Some(1_000),
        last_read: Some(2_000),
        day_bucket: 11,
        day_increments: 2,
    };
    let rec3 = UsageRecord {
        surfaced: 0,
        read: 5,
        last_surfaced: None,
        last_read: Some(99_000),
        day_bucket: 22,
        day_increments: 1,
    };
    store
        .write_usage_batch(&[
            (keys[1].clone(), rec1.clone()),
            (keys[3].clone(), rec3.clone()),
        ])
        .unwrap();

    let result = store.read_usage_batch(&keys).unwrap();
    assert_eq!(result.len(), 5, "one entry per input key, order preserved");
    assert_eq!(result[0], None, "k0 has no row");
    assert_eq!(result[1], Some(rec1), "k1's row, at k1's index");
    assert_eq!(result[2], None, "k2 has no row");
    assert_eq!(result[3], Some(rec3), "k3's row, at k3's index");
    assert_eq!(result[4], None, "k4 has no row");
}

/// R9 — the wired path: two identical-but-for-key old items, one read
/// recently, the other never touched. Through the REAL `retrieve_semantic`
/// (RRF fusion + decay), the used item must rank strictly above and score
/// strictly higher — this fails if `decay_inputs` is right but not wired
/// into `memory.rs`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_used_old_item_outranks_an_identical_unused_one() {
    let memory = make_memory("spec06-r9-used-outranks").await;
    let old_ts = Utc::now() - Duration::days(300);
    let content = "scheduler pools alpha particles bravo charlie retention signal";

    memory
        .store_insight("used", content, meta("t", old_ts, 0.5))
        .await
        .unwrap();
    memory
        .store_insight("unused", content, meta("t", old_ts, 0.5))
        .await
        .unwrap();

    // Read "used" a few times (direct fetch = UsageKind::Read), then flush
    // so the ranking site's read_usage_batch (a pure READ) can see it.
    for _ in 0..3 {
        memory.get_item("used").await.unwrap();
    }
    memory.flush().await.unwrap();

    let results = memory
        .retrieve_semantic(Some("t"), content, 10)
        .await
        .unwrap();
    let used_pos = results
        .iter()
        .position(|(i, _)| i.key == "used")
        .expect("used item must be returned");
    let unused_pos = results
        .iter()
        .position(|(i, _)| i.key == "unused")
        .expect("unused item must be returned");
    let used_score = results[used_pos].1;
    let unused_score = results[unused_pos].1;

    assert!(
        used_pos < unused_pos,
        "the used item must rank strictly above the unused one; \
         used_pos={used_pos} unused_pos={unused_pos}"
    );
    assert!(
        used_score > unused_score,
        "the used item's score must be strictly greater; \
         used={used_score} unused={unused_score}"
    );
    // D3: a bare `>` passes even if ONLY the multiplier (no clock reset)
    // moved the score — at 300d, read=3, that gets you decay 0.1462 vs
    // 0.1004 (~1.46x), which is `>` but not the real signal. The REAL
    // signal is the clock reset (`last_touched`, R3): decay ~1.0 vs 0.1004
    // (~9.9x). A ratio bound this high is unreachable by the multiplier
    // alone, so it can only pass if the clock is actually wired in.
    let ratio = used_score / unused_score;
    assert!(
        ratio > 5.0,
        "the used item's score must be more than 5x the unused item's — a \
         smaller ratio is reachable by the use multiplier alone, without the \
         clock reset (R3) actually being wired in; ratio={ratio} used={used_score} \
         unused={unused_score}"
    );
}

/// R10 — a recently-read old item survives archival that the SAME fixture,
/// without usage, does not. `half_life_days`/`decay_floor` are chosen (not
/// the library defaults) so the arithmetic is unambiguous at the read count
/// achievable through the public API within one UTC day
/// (`USAGE_DAILY_INCREMENT_CAP` caps it at 3).
///
/// D3: age is **1000 d**, deliberately far enough out that the use
/// multiplier ALONE cannot save the item — this is what makes the fixture
/// sensitive to the clock (`last_touched`, R3), not just the multiplier.
/// With read=3, mult ≈ `1+ln4 ≈ 2.386`, so a mutated `last_touched` that
/// ignores `last_read` still gives `h_eff ≈ 238.6d` and
/// `decay = 0.5^(1000/238.6) ≈ 0.0547`, `decayed_importance ≈ 0.027 < 0.1`
/// — STILL archived. Only the clock reset (age → ~0, decay ≈ 1.0,
/// decayed_importance ≈ 0.5) clears the 0.1 floor. Without usage at all:
/// `decay = 0.5^(1000/100) ≈ 0.001`, decayed_importance ≈ 0.0005 < 0.1
/// (archived).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recently_read_old_item_is_not_archived() {
    let memory = make_memory("spec06-r10-recent-read-survives").await;
    let old_ts = Utc::now() - Duration::days(1000);
    let opts = ConsolidateOptions {
        half_life_days: 100.0,
        decay_floor: 0.1,
        ..Default::default()
    };

    // Deliberately unrelated content (no shared concepts) so consolidate's
    // Layer 1 lexical-duplicate merge does not fold these two items into
    // one before Step 3 ever runs — that would confound this test with an
    // unrelated mechanism.
    memory
        .store_insight(
            "read-recently",
            "gardening tulips bloom in the spring meadow",
            meta("t", old_ts, 0.5),
        )
        .await
        .unwrap();
    memory
        .store_insight(
            "never-read",
            "turbine engines power the diesel locomotive freight",
            meta("t", old_ts, 0.5),
        )
        .await
        .unwrap();

    for _ in 0..3 {
        memory.get_item("read-recently").await.unwrap();
    }
    memory.flush().await.unwrap();

    let report = memory.consolidate(opts).await.unwrap();
    assert!(
        report.memories_archived >= 1,
        "precondition: the untouched fixture must actually be archived \
         this run, or the comparison proves nothing; report={report:?}"
    );

    let live = memory.retrieve_for_topic("t", 10).await.unwrap();
    let live_keys: Vec<&str> = live.iter().map(|i| i.key.as_str()).collect();
    assert!(
        live_keys.contains(&"read-recently"),
        "the recently-read item must still be live; live={live_keys:?}"
    );
    assert!(
        !live_keys.contains(&"never-read"),
        "the SAME fixture without usage must have been archived; live={live_keys:?}"
    );
}

/// R11 — `AgentMemory::consolidate` flushes pending usage deltas BEFORE
/// delegating to the archival pass, so a read recorded earlier in the
/// current (unflushed) commit window is still visible to Step 3. This test
/// deliberately does NOT call `flush()` between the read and `consolidate`
/// — it must fail without the pre-flush in `AgentMemory::consolidate`.
///
/// D4: this must NOT depend on winning a race against the background
/// commit task, which flushes usage deltas of its own accord ~500ms after
/// anything calls `commit_notify.notify_one()` (`memory.rs`'s
/// `spawn_commit_task`) — `store_insight` is the ONLY thing that calls it.
/// So the item here is seeded through a RAW `RedbStore` handle, opened and
/// dropped BEFORE `AgentMemory::new` ever touches this data dir. This
/// `AgentMemory` instance therefore never calls `store_insight`, so
/// `commit_notify` is never signalled, so the background task stays
/// parked on its first wait forever — it is structurally incapable of
/// flushing anything during this test, at any wall-clock speed. The ONLY
/// way the read below can be visible to `consolidate`'s Step 3 is
/// `AgentMemory::consolidate`'s own pre-flush.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consolidation_sees_a_read_from_the_current_commit_window() {
    let dir = test_support::tmp_workspace("spec06-r11-preflush");
    let old_ts = Utc::now() - Duration::days(400);
    let opts = ConsolidateOptions {
        half_life_days: 100.0,
        decay_floor: 0.1,
        ..Default::default()
    };

    {
        // Raw seed: no AgentMemory involved yet, so nothing can call
        // `commit_notify.notify_one()`.
        let store = RedbStore::open(&dir).unwrap();
        store
            .store_item(&MemoryItem {
                key: "just-read".to_string(),
                content: "old untagged content c".to_string(),
                metadata: meta("t", old_ts, 0.5),
            })
            .unwrap();
    } // dropped: no lingering handle when AgentMemory opens the same dir.

    let memory = AgentMemory::new(
        MemoryConfig {
            data_dir: dir,
            embedding_dim: 8,
            calibration_sample_size: 4,
            vector_backend: VectorBackendKind::Hnsw,
            concept_graph_enabled: true,
        },
        Box::new(MockEmbedder::new(8)),
    )
    .await
    .unwrap();

    for _ in 0..3 {
        memory.get_item("just-read").await.unwrap();
    }
    // No explicit flush() here — the delta sits only in `usage_deltas`, and
    // (per the doc comment above) the background task cannot reach it
    // either: `store_insight` was never called through THIS instance, so
    // `commit_notify` was never signalled.

    memory.consolidate(opts).await.unwrap();

    let live = memory.retrieve_for_topic("t", 10).await.unwrap();
    assert!(
        live.iter().any(|i| i.key == "just-read"),
        "the read from the current (unflushed) commit window must have \
         been visible to archival — this is R11's pre-flush requirement"
    );
}

/// R12/N5 — the query path performs no store write. `retrieve_semantic`
/// queues an in-memory `note_surfaced` delta, but must not flush it: the
/// underlying USAGE row stays absent until an explicit `flush()`,
/// `consolidate()`, or the background commit task runs.
///
/// D4: same determinism problem as R11, mirrored — `store_insight` would
/// start the background commit task's window, and whether that window
/// elapses before the `usage_store_peek` check below is pure wall-clock
/// luck. Instead, the item is seeded via a RAW `RedbStore` handle
/// (`store_item_with_vector`, using the SAME embedding `retrieve_semantic`
/// will compute for the identical query text, so vector search finds it —
/// fulltext is not needed), opened and dropped BEFORE `AgentMemory::new`.
/// `store_insight` is never called through the resulting `AgentMemory`, so
/// `commit_notify` is never signalled and the background task cannot act
/// at any speed — the ONLY thing left that could write the USAGE row is
/// `retrieve_semantic` itself, which is exactly the property under test.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_query_path_writes_nothing() {
    let dir = test_support::tmp_workspace("spec06-r12-query-writes-nothing");
    let content = "scheduler pools alpha particles delta echo";
    let embedding = MockEmbedder::new(8).embed(content).await.unwrap();

    {
        let store = RedbStore::open(&dir).unwrap();
        store
            .store_item_with_vector(
                &MemoryItem {
                    key: "queried".to_string(),
                    content: content.to_string(),
                    metadata: meta("t", Utc::now(), 0.5),
                },
                &embedding,
            )
            .unwrap();
    } // dropped: no lingering handle when AgentMemory opens the same dir.

    let memory = AgentMemory::new(
        MemoryConfig {
            data_dir: dir,
            embedding_dim: 8,
            calibration_sample_size: 4,
            vector_backend: VectorBackendKind::Hnsw,
            concept_graph_enabled: true,
        },
        Box::new(MockEmbedder::new(8)),
    )
    .await
    .unwrap();

    let results = memory
        .retrieve_semantic(Some("t"), content, 10)
        .await
        .unwrap();
    assert!(
        results.iter().any(|(i, _)| i.key == "queried"),
        "precondition: the item must actually be surfaced by the query \
         (via vector search — the raw seed carries no fulltext doc); \
         got {results:?}"
    );

    let peeked = memory.usage_store_peek("queried").await.unwrap();
    assert!(
        peeked.is_none(),
        "the query path must not have written to the store yet; got {peeked:?}"
    );
}

/// R13 (the archival control) — D2: a 6-item corpus of mixed ages/kinds,
/// USAGE empty, `ConsolidateOptions::default()` (half_life_days=29.5,
/// decay_floor=0.05). The archived key set must equal the LITERAL expected
/// set, and `memories_archived` must equal the LITERAL expected count.
///
/// This is the one a pure `decay_inputs` unit test structurally cannot
/// catch: a unit test only sees what the function RETURNS, never what the
/// caller (`consolidate.rs` Step 3) actually PASSES to it. Falsification 1
/// (doubling `opts.half_life_days` at the archival call site) can only be
/// caught by a test that drives the real archival call site end to end,
/// which is this one.
///
/// Content is deliberately drawn from six unrelated domains (no shared
/// vocabulary) so consolidate's Layer 1 lexical-duplicate merge cannot
/// fold any pair together and confound the archival comparison.
///
/// Expected outcome, by hand:
/// - fresh-rule       (type:rule, Topic,  age=0d,   imp=0.5): half_life=365,  decay=1.0,     decayed=0.5     -> LIVE
/// - old-rule         (type:rule, Topic,  age=800d, imp=0.5): half_life=365,  decay=0.2188,  decayed=0.1094  -> LIVE
/// - ancient-activity (type:activity, Topic, age=100d, imp=0.5): half_life=14, decay=0.00708, decayed=0.00354 -> ARCHIVED
/// - fresh-activity   (type:activity, Topic, age=1d,   imp=0.5): half_life=14, decay=0.9517,  decayed=0.4758  -> LIVE
/// - untagged-old     (untagged, Topic, age=110d, imp=0.3): half_life=29.5, decay=0.0753, decayed=0.0226 -> ARCHIVED
/// - global-finding   (type:finding, Global, age=250d, imp=0.4): half_life=180, decay=0.3819, decayed=0.1528 -> LIVE
///
/// `half_life_for` only consults `opts.half_life_days` (the `default_half_life`
/// parameter) for a TAGGED item's fallback branch — every `type:*` item here
/// (rule/activity/finding) gets its half-life from the fixed ladder, entirely
/// independent of `opts.half_life_days`. So falsification mutation 1
/// (`opts.half_life_days * 2.0` at the archival call site) can only ever
/// affect `untagged-old`, the one item with NO `type:` tag: 110d is chosen so
/// normal (29.5d half-life) archives it (0.0226 < 0.05) but doubled (59d)
/// rescues it (decay 0.2746, decayed_importance 0.0824 > 0.05) — that flip is
/// what makes the archived SET actually change under the mutation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consolidation_archives_the_same_keys_when_usage_is_empty() {
    let memory = make_memory("spec06-r13-archival-control").await;
    let now = Utc::now();

    struct Fixture {
        key: &'static str,
        content: &'static str,
        tags: &'static [&'static str],
        scope: MemoryScope,
        age_days: i64,
        importance: f32,
    }

    let fixtures: Vec<Fixture> = vec![
        Fixture {
            key: "fresh-rule",
            content: "always validate input before processing user requests",
            tags: &["type:rule"],
            scope: MemoryScope::Topic("t".to_string()),
            age_days: 0,
            importance: 0.5,
        },
        Fixture {
            key: "old-rule",
            content: "database migrations must run inside a single transaction",
            tags: &["type:rule"],
            scope: MemoryScope::Topic("t".to_string()),
            age_days: 800,
            importance: 0.5,
        },
        Fixture {
            key: "ancient-activity",
            content: "renamed variable foo to bar in the parser module",
            tags: &["type:activity"],
            scope: MemoryScope::Topic("t".to_string()),
            age_days: 100,
            importance: 0.5,
        },
        Fixture {
            key: "fresh-activity",
            content: "fixed a typo in the changelog entry for release two",
            tags: &["type:activity"],
            scope: MemoryScope::Topic("t".to_string()),
            age_days: 1,
            importance: 0.5,
        },
        Fixture {
            key: "untagged-old",
            content: "the weather today is unusually cold and windy",
            tags: &[],
            scope: MemoryScope::Topic("t".to_string()),
            age_days: 110,
            importance: 0.3,
        },
        Fixture {
            key: "global-finding",
            content: "quantum entanglement enables correlated measurement outcomes",
            tags: &["type:finding"],
            scope: MemoryScope::Global,
            age_days: 250,
            importance: 0.4,
        },
    ];

    for f in &fixtures {
        memory
            .store_insight(
                f.key,
                f.content,
                Metadata {
                    topic: "t".to_string(),
                    related_topics: vec![],
                    tags: f.tags.iter().map(|t| t.to_string()).collect(),
                    scope: f.scope.clone(),
                    timestamp: now - Duration::days(f.age_days),
                    importance: f.importance,
                },
            )
            .await
            .unwrap();
    }

    // The decay-archive cap (F03f, default 0.02 = 1 item on a 6-item store) has its own test
    // (`integration_consolidate::test_decay_archive_is_capped_per_run`); this test is about the
    // archived SET being independent of usage, so it sweeps uncapped explicitly.
    let report = memory
        .consolidate(ConsolidateOptions {
            max_decay_archive_fraction: 0.0,
            ..Default::default()
        })
        .await
        .unwrap();

    let mut archived: Vec<&str> = Vec::new();
    for f in &fixtures {
        if memory.get_item(f.key).await.unwrap().is_none() {
            archived.push(f.key);
        }
    }
    archived.sort();

    let mut expected = vec!["ancient-activity", "untagged-old"];
    expected.sort();

    assert_eq!(
        archived, expected,
        "the archived key set must equal the literal expected set exactly"
    );
    assert_eq!(
        report.memories_archived, 2,
        "memories_archived must equal the literal expected count exactly; report={report:?}"
    );
}

/// D5: a thin integration-level copy of `search.rs`'s
/// `an_item_with_no_usage_decays_exactly_as_today` (the R13 control), so
/// the spec's own exit criterion —
/// `cargo test --quiet -p agent-memory-core --test integration_usage_retention
///  an_item_with_no_usage_decays_exactly_as_today` — has something to find.
/// The full sweep (every ladder kind x both scopes x three ages) lives in
/// `search.rs`'s `mod tests` and is covered by the OTHER exit criterion
/// (`--lib search::`); this copy exercises the identical assertion once,
/// through the crate's PUBLIC API only, to prove the same guarantee holds
/// from outside the crate too — not a full re-sweep.
#[test]
fn an_item_with_no_usage_decays_exactly_as_today() {
    use agent_memory_core::search::{decay_inputs, half_life_for};

    let now = Utc::now();
    let mut it = MemoryItem {
        key: "k".to_string(),
        content: "c".to_string(),
        metadata: Metadata {
            topic: "t".to_string(),
            related_topics: vec![],
            tags: vec!["type:rule".to_string()],
            scope: MemoryScope::Topic("t".to_string()),
            timestamp: now,
            importance: 0.5,
        },
    };
    for age in [0i64, 30, 400] {
        it.metadata.timestamp = now - Duration::days(age);
        let (touched, h) = decay_inputs(&it, None, 29.5, now);
        assert_eq!(
            touched, it.metadata.timestamp,
            "age={age}: clock must be bit-identical to the timestamp with no usage"
        );
        assert_eq!(
            h,
            half_life_for(&it, 29.5),
            "age={age}: half-life must be bit-identical, not folded, with no usage"
        );
    }
}
