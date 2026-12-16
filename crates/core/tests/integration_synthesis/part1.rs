use super::*;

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
