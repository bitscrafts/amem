use super::*;

/// F03f (Opus full codebase review 2026-12-16): the decay step may archive at most
/// `max(1, floor(live * max_decay_archive_fraction))` items in one run; a second run with a larger
/// budget (or the cap disabled) archives the rest. Without the cap a decay_floor slightly off could
/// archive the entire store in one pass.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_decay_archive_is_capped_per_run() {
    let data_dir = test_support::tmp_workspace("consolidate-decay-cap");
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: false,
    };
    let memory = AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .unwrap();

    let old_timestamp = Utc::now() - Duration::days(200);
    for i in 0..20 {
        let meta = Metadata {
            topic: "cap".to_string(),
            related_topics: vec![],
            tags: vec![],
            scope: MemoryScope::Topic("cap".to_string()),
            timestamp: old_timestamp,
            importance: 0.01_f32,
        };
        // Distinct wording per item so the lexical/cosine duplicate merge does not consume them
        // before the decay step (identical bodies would merge first: 19 merges + 1 decay).
        let body = format!("stale item {i} distinct marker{i}",);
        memory
            .store_insight(&format!("cap-item-{i}"), &body, meta)
            .await
            .unwrap();
    }

    let opts = ConsolidateOptions {
        decay_floor: 0.1,
        max_decay_archive_fraction: 0.15, // budget = floor(20 * 0.15) = 3
        ..Default::default()
    };
    let first = memory.consolidate(opts).await.unwrap();
    assert_eq!(
        first.memories_archived, 3,
        "first run must archive exactly the cap (3 of 20); got {first:?}"
    );
    let live_after_first = memory.retrieve_for_topic("cap", 50).await.unwrap().len();
    assert_eq!(
        live_after_first, 17,
        "17 items must stay live after the capped run"
    );

    // Second run with the cap disabled archives the rest (explicit full sweep, fraction 0.0).
    let opts2 = ConsolidateOptions {
        decay_floor: 0.1,
        max_decay_archive_fraction: 0.0,
        ..Default::default()
    };
    let second = memory.consolidate(opts2).await.unwrap();
    assert!(
        second.memories_archived >= 17,
        "an uncapped run archives the remaining eligible items; got {second:?}"
    );
}
