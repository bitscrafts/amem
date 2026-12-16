use super::*;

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
