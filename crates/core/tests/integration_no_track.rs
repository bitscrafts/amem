//! OPS-026 / Opus context-quality review D3: `X-Amem-No-Track` eval scope.
//!
//! `note_surfaced` and `note_read` feed the usage counters that move the decay clock, so a
//! measurement that calls the endpoints it measures perturbs the ranking it observes (the review
//! saw gold items jump to #1 right after it fetched them). `tracking::scope_no_track` suppresses
//! both; the control (same calls outside the scope) must still count.

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::tracking::{scope_no_track, suppressed};
use agent_memory_core::types::{MemoryScope, Metadata};
use chrono::Utc;

async fn make_memory() -> (AgentMemory, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let config = MemoryConfig {
        data_dir: dir.path().to_path_buf(),
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: false,
    };
    let memory = AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .unwrap();
    (memory, dir)
}

fn meta() -> Metadata {
    Metadata {
        topic: "t".to_string(),
        related_topics: vec![],
        tags: vec!["type:finding".to_string()],
        scope: MemoryScope::Topic("t".to_string()),
        timestamp: Utc::now(),
        importance: 0.5,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_track_scope_suppresses_surfaced_and_read_counters() {
    let (memory, _dir) = make_memory().await;
    memory
        .store_insight("k1", "zebra quantum harmonica scheduling", meta())
        .await
        .unwrap();

    assert!(!suppressed(), "outside the scope tracking is on");

    // Control: normal search + direct GET count.
    let _ = memory.retrieve_for_topic("t", 3).await.unwrap();
    let _ = memory.get_item("k1").await.unwrap();
    let rec = memory
        .usage_for("k1")
        .await
        .unwrap()
        .expect("usage record exists");
    assert_eq!(rec.surfaced, 1, "control: one surfacing");
    assert_eq!(rec.read, 1, "control: one read");

    // Scoped calls: same endpoints, zero new counters.
    let (hits, item) = scope_no_track(async {
        assert!(suppressed(), "inside the scope tracking is suppressed");
        let hits = memory.retrieve_for_topic("t", 3).await.unwrap();
        let item = memory.get_item("k1").await.unwrap();
        (hits.len(), item.is_some())
    })
    .await;
    assert_eq!(hits, 1, "the item is still returned inside the scope");
    assert!(item, "get_item still returns the item inside the scope");
    let rec = memory
        .usage_for("k1")
        .await
        .unwrap()
        .expect("usage record exists");
    assert_eq!(rec.surfaced, 1, "no-track must not increment surfaced");
    assert_eq!(rec.read, 1, "no-track must not increment read");

    // Control after the scope: tracking still works.
    assert!(!suppressed(), "scope ended with the future");
    let _ = memory.retrieve_for_topic("t", 3).await.unwrap();
    let rec = memory
        .usage_for("k1")
        .await
        .unwrap()
        .expect("usage record exists");
    assert_eq!(rec.surfaced, 2, "after the scope surfacing counts again");
}
