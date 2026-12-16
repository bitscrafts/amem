use super::*;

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
