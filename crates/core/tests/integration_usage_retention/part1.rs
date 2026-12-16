use super::*;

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
