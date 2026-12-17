//! DEF-047 (Opus context-quality review 2026-12-17): topic-scoped items were invisible to a
//! caller searching another topic (the hook hard-codes `workspace`; 5/24 gold items live in
//! `hermes` or `amem`). The special topic `_all` removes the visibility filter; any other topic
//! name keeps the exact/global/shared rule (the control).

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::types::{MemoryScope, Metadata};
use chrono::Utc;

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

fn meta(topic: &str) -> Metadata {
    Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: vec!["type:finding".to_string()],
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp: Utc::now(),
        importance: 0.5,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn topic_all_reaches_topic_scoped_knowledge_and_named_topic_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let memory = make_memory(dir.path()).await;
    memory
        .store_insight(
            "hermes/rule/x",
            "zebra quantum harmonica rule",
            meta("hermes"),
        )
        .await
        .unwrap();
    memory
        .store_insight(
            "workspace/n/y",
            "zebra quantum harmonica note",
            meta("workspace"),
        )
        .await
        .unwrap();

    memory.flush().await.unwrap();

    // Control: searching topic workspace only sees workspace-visible items.
    let ws = memory
        .search_with_type("zebra quantum harmonica", "workspace", 5, None)
        .await
        .unwrap();
    let ws_keys: Vec<&str> = ws.iter().map(|(i, _)| i.key.as_str()).collect();
    assert!(ws_keys.contains(&"workspace/n/y"));
    assert!(
        !ws_keys.contains(&"hermes/rule/x"),
        "control: hermes item hidden from workspace: {ws_keys:?}"
    );

    // _all: the topic-scoped hermes item is reachable.
    let all = memory
        .search_with_type("zebra quantum harmonica", "_all", 5, None)
        .await
        .unwrap();
    let all_keys: Vec<&str> = all.iter().map(|(i, _)| i.key.as_str()).collect();
    assert!(
        all_keys.contains(&"hermes/rule/x"),
        "_all must find the hermes item: {all_keys:?}"
    );
    assert!(
        all_keys.contains(&"workspace/n/y"),
        "_all keeps the workspace item: {all_keys:?}"
    );

    // _all with a type filter still filters.
    let filtered = memory
        .search_with_type("zebra quantum harmonica", "_all", 5, Some("finding".into()))
        .await
        .unwrap();
    assert_eq!(filtered.len(), 2);
    let none = memory
        .search_with_type("zebra quantum harmonica", "_all", 5, Some("ops".into()))
        .await
        .unwrap();
    assert!(none.is_empty(), "type filter must still apply with _all");
}
