//! DEF-066 part 3: an old item whose KEY/TAGS carry the query's terms must not be erased by the
//! recency prior; content-only matches keep their plain decay so usage ordering still holds.

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::types::{MemoryScope, Metadata};
use chrono::{Duration, Utc};

fn meta(tags: &[&str], at: chrono::DateTime<Utc>) -> Metadata {
    Metadata {
        topic: "amem".to_string(),
        related_topics: vec![],
        tags: tags.iter().map(|s| s.to_string()).collect(),
        scope: MemoryScope::Topic("amem".to_string()),
        timestamp: at,
        importance: 0.5,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn old_exact_identity_terms_survive_the_recency_prior() {
    let dir = tempfile::tempdir().unwrap();
    let mem = AgentMemory::new(
        MemoryConfig {
            data_dir: dir.path().to_path_buf(),
            embedding_dim: 8,
            calibration_sample_size: 4,
            vector_backend: VectorBackendKind::Hnsw,
            concept_graph_enabled: false,
        },
        Box::new(MockEmbedder::new(8)),
    )
    .await
    .unwrap();
    let now = Utc::now();
    let old = now - Duration::days(400);
    for i in 0..30 {
        mem.store_insight(
            &format!("amem/note-{i}"),
            &format!("cobalt turbine notes for ledger {i}"),
            meta(&["turbine", "notes"], now),
        )
        .await
        .unwrap();
    }
    // Identity: key segment `finding-cobalt-calibration`, tag `turbine` -> both query terms.
    mem.store_insight(
        "amem/finding-cobalt-calibration",
        "finding cobalt calibration turbine manual page",
        meta(&["turbine", "type:finding"], old),
    )
    .await
    .unwrap();
    // Control: old item matching only one identity term (`turbine`) stays subject to decay.
    mem.store_insight(
        "amem/archive-notes",
        "turbine archive ledger",
        meta(&["turbine", "archive"], old),
    )
    .await
    .unwrap();
    mem.flush().await.unwrap();
    let query = "finding-cobalt-calibration turbine";
    let hits = mem.retrieve_semantic(None, query, 3).await.unwrap();
    let keys: Vec<&str> = hits.iter().map(|(i, _)| i.key.as_str()).collect();
    assert!(
        keys.contains(&"amem/finding-cobalt-calibration"),
        "the old item whose key/tags carry every query term must stay reachable: {keys:?}"
    );
}
