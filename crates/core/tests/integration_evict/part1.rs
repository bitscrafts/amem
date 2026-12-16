use super::*;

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
