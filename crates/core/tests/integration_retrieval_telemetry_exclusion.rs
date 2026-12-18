//! DEF-053: telemetry rows (`workspace/activity/*`) must not bury knowledge in retrieval.
//! Default search excludes them; the explicit switch brings them back; topic/tag reads and
//! exact-key reads are unchanged (controls).

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::types::{MemoryScope, Metadata};
use chrono::{Duration, Utc};

async fn make_memory(dir: &std::path::Path) -> AgentMemory {
    let config = MemoryConfig {
        data_dir: dir.to_path_buf(),
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: false,
    };
    AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .unwrap()
}

fn meta(topic: &str, tags: &[&str], age_days: i64) -> Metadata {
    Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: tags.iter().map(|s| s.to_string()).collect(),
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp: Utc::now() - Duration::days(age_days),
        importance: 0.5,
    }
}

async fn seeded() -> (AgentMemory, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mem = make_memory(dir.path()).await;
    // One old knowledge item...
    mem.store_insight(
        "amem/finding-old",
        "zebra quantum harmonica knowledge payload",
        meta("amem", &["type:finding"], 200),
    )
    .await
    .unwrap();
    // ...and 20 fresh telemetry ledger rows sharing the same terms.
    for i in 0..20 {
        mem.store_insight(
            &format!("workspace/activity/ledger/20261218/call_{i}"),
            "zebra quantum harmonica ledger payload",
            meta("workspace", &["hermes", "ledger"], 0),
        )
        .await
        .unwrap();
    }
    mem.flush().await.unwrap();
    (mem, dir)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn telemetry_items_do_not_displace_knowledge_in_search() {
    let (mem, _dir) = seeded().await;
    let hits = mem
        .retrieve_semantic(None, "zebra quantum harmonica", 3)
        .await
        .unwrap();
    let keys: Vec<&str> = hits.iter().map(|(i, _)| i.key.as_str()).collect();
    assert!(
        keys.contains(&"amem/finding-old"),
        "knowledge must be in top-3: {keys:?}"
    );
    assert!(
        !keys.iter().any(|k| k.starts_with("workspace/activity/")),
        "telemetry must be excluded by default: {keys:?}"
    );
    // Control: the explicit switch returns the telemetry rows too.
    let all = mem
        .retrieve_semantic_with(None, "zebra quantum harmonica", 3, true)
        .await
        .unwrap();
    let all_keys: Vec<&str> = all.iter().map(|(i, _)| i.key.as_str()).collect();
    assert!(
        all_keys
            .iter()
            .any(|k| k.starts_with("workspace/activity/")),
        "include_telemetry=true must show telemetry: {all_keys:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn search_with_type_applies_the_same_telemetry_default() {
    let (mem, _dir) = seeded().await;
    let def = mem
        .search_with_type_with("zebra quantum harmonica", "_all", 3, None, false)
        .await
        .unwrap();
    let keys: Vec<&str> = def.iter().map(|(i, _)| i.key.as_str()).collect();
    assert!(keys.contains(&"amem/finding-old"), "{keys:?}");
    assert!(
        !keys.iter().any(|k| k.starts_with("workspace/activity/")),
        "{keys:?}"
    );
    let inc = mem
        .search_with_type_with("zebra quantum harmonica", "_all", 3, None, true)
        .await
        .unwrap();
    assert!(
        inc.iter()
            .any(|(i, _)| i.key.starts_with("workspace/activity/")),
        "include_telemetry=true returns telemetry"
    );
    // The type filter still applies on both paths.
    let filtered = mem
        .search_with_type_with(
            "zebra quantum harmonica",
            "_all",
            5,
            Some("finding".into()),
            false,
        )
        .await
        .unwrap();
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].0.key, "amem/finding-old");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retrieve_for_topic_and_by_tag_still_see_telemetry() {
    let (mem, _dir) = seeded().await;
    let topic = mem.retrieve_for_topic("workspace", 5).await.unwrap();
    assert!(
        topic
            .iter()
            .any(|i| i.key.starts_with("workspace/activity/")),
        "retrieve_for_topic is unchanged: {:?}",
        topic.iter().map(|i| &i.key).collect::<Vec<_>>()
    );
    let tagged = mem.retrieve_by_tag("ledger", 5).await.unwrap();
    assert!(
        tagged
            .iter()
            .any(|i| i.key.starts_with("workspace/activity/"))
    );
    let direct = mem
        .get_item("workspace/activity/ledger/20261218/call_0")
        .await
        .unwrap();
    assert!(direct.is_some(), "exact-key read unchanged");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn knowledge_is_not_starved_by_a_telemetry_heavy_candidate_window() {
    // DEF-066: 150 fresh telemetry rows sharing the query terms fill the old k*10 window; the one
    // knowledge item must still be returned by the default path (k=1 -> over-fetch 500).
    let dir = tempfile::tempdir().unwrap();
    let mem = make_memory(dir.path()).await;
    for i in 0..150 {
        mem.store_insight(
            &format!("workspace/activity/ledger/20261218/st_{i}"),
            "cobalt turbine calibration ledger",
            meta("workspace", &["ledger"], 0),
        )
        .await
        .unwrap();
    }
    mem.store_insight(
        "amem/finding-cobalt",
        "cobalt turbine calibration manual",
        meta("amem", &["type:finding"], 120),
    )
    .await
    .unwrap();
    mem.flush().await.unwrap();
    let hits = mem
        .retrieve_semantic(None, "cobalt turbine calibration", 1)
        .await
        .unwrap();
    assert_eq!(
        hits.first().map(|(i, _)| i.key.as_str()),
        Some("amem/finding-cobalt"),
        "the knowledge item must not be starved by telemetry candidates"
    );
}
