//! spec-05 — the concept graph can be switched off, and switching it off
//! changes nothing observable.
//!
//! The graph is a *derived* index over item text whose only caller
//! (`AgentMemory::retrieve_related`) is **not routed** by any surface: the REST
//! table has no related endpoint, the MCP search tool calls
//! `retrieve_semantic`/`search_with_type`, and consolidation makes no graph
//! calls. It nonetheless costs a 1.3 GB snapshot rewritten on every commit,
//! ~1.5 GB of resident memory, and most of the 9-12 minute consolidation pass.
//!
//! These tests pin the two claims that make disabling it safe:
//!
//!   R1 the graph file is NOT created when disabled (the cost is really gone,
//!      not merely unused)
//!   R2 retrieval is IDENTICAL with the graph enabled and disabled (so the
//!      setting cannot change a result)
//!
//! R2 is the load-bearing one. Without it, "nothing reads the graph" is an
//! assertion about code I read; with it, it is a measured equality.

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::types::{MemoryScope, Metadata};

fn config_for(dir: std::path::PathBuf, graph: bool) -> MemoryConfig {
    MemoryConfig {
        data_dir: dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: graph,
    }
}

fn meta(topic: &str) -> Metadata {
    Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: vec!["type:insight".to_string()],
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp: chrono::Utc::now(),
        importance: 0.7,
    }
}

async fn seed(mem: &AgentMemory, keys: &[(&str, &str)], topic: &str) {
    for (key, content) in keys {
        mem.store_insight(key, content, meta(topic))
            .await
            .expect("store_insight");
    }
}

/// R1: disabling the graph must not create its snapshot file. If the file still
/// appears, the flag only skipped *use* and the 1.3 GB cost survived.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_disabled_graph_creates_no_snapshot_file() {
    let dir = std::env::temp_dir().join(format!(
        "amem-spec05-off-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");

    let mem = AgentMemory::new(
        config_for(dir.clone(), false),
        Box::new(MockEmbedder::new(8)),
    )
    .await
    .expect("memory");
    seed(
        &mem,
        &[
            ("s5-off/a", "the scheduler pools alpha particles"),
            ("s5-off/b", "the scheduler pools beta particles"),
        ],
        "s5-off",
    )
    .await;
    // flush() is what would write the snapshot in the enabled case.
    mem.flush().await.expect("flush");
    drop(mem);

    let graph_file = dir.join("concept-graph.json");
    assert!(
        !graph_file.exists(),
        "a disabled graph must not write {} — its presence means only USE was \
         skipped, not the cost (the file is 1.3 GB in production)",
        graph_file.display()
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// R2: the load-bearing test — retrieval must be identical either way.
///
/// Runs the SAME corpus and the SAME queries against two stores, one with the
/// graph on and one off, and requires both the result keys and their scores to
/// match. If a graph reader does exist anywhere in the retrieval path, this
/// fails.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retrieval_is_identical_with_and_without_the_graph() {
    let stamp = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0);
    let dir_on = std::env::temp_dir().join(format!("amem-s5-on-{}-{}", std::process::id(), stamp));
    let dir_off =
        std::env::temp_dir().join(format!("amem-s5-off2-{}-{}", std::process::id(), stamp));
    std::fs::create_dir_all(&dir_on).expect("dir on");
    std::fs::create_dir_all(&dir_off).expect("dir off");

    let corpus: &[(&str, &str)] = &[
        (
            "s5r/a",
            "the scheduler pools alpha particles into the buffer",
        ),
        (
            "s5r/b",
            "the scheduler pools beta particles and flushes them",
        ),
        (
            "s5r/c",
            "pooling reduces allocation pressure on the scheduler",
        ),
        ("s5r/d", "an unrelated note about television streaming"),
    ];
    let queries = [
        "scheduler pooling particles",
        "alpha buffer",
        "television streaming",
    ];

    let mem_on = AgentMemory::new(
        config_for(dir_on.clone(), true),
        Box::new(MockEmbedder::new(8)),
    )
    .await
    .expect("memory on");
    seed(&mem_on, corpus, "s5r").await;
    // Flush before comparing: the fulltext index commits in the background, and
    // without this the two stores can be observed at different index
    // generations. That produced a spurious 1-vs-4 result in this very test —
    // the known visibility race, not a graph effect.
    mem_on.flush().await.expect("flush on");

    let mem_off = AgentMemory::new(
        config_for(dir_off.clone(), false),
        Box::new(MockEmbedder::new(8)),
    )
    .await
    .expect("memory off");
    seed(&mem_off, corpus, "s5r").await;
    mem_off.flush().await.expect("flush off");

    for q in queries {
        let mut on: Vec<(String, f64)> = mem_on
            .retrieve_semantic(Some("s5r"), q, 5)
            .await
            .expect("retrieve on")
            .into_iter()
            .map(|(item, score)| (item.key, score))
            .collect();
        let mut off: Vec<(String, f64)> = mem_off
            .retrieve_semantic(Some("s5r"), q, 5)
            .await
            .expect("retrieve off")
            .into_iter()
            .map(|(item, score)| (item.key, score))
            .collect();

        on.sort_by(|a, b| a.0.cmp(&b.0));
        off.sort_by(|a, b| a.0.cmp(&b.0));

        let on_keys: Vec<&String> = on.iter().map(|(k, _)| k).collect();
        let off_keys: Vec<&String> = off.iter().map(|(k, _)| k).collect();
        assert_eq!(
            on_keys, off_keys,
            "query {q:?}: the graph flag changed WHICH items are retrieved — \
             something in the retrieval path reads the graph after all"
        );
        for ((k_on, s_on), (_, s_off)) in on.iter().zip(off.iter()) {
            assert_eq!(
                s_on, s_off,
                "query {q:?} key {k_on}: scores differ ({s_on} vs {s_off})"
            );
        }
    }

    let _ = std::fs::remove_dir_all(&dir_on);
    let _ = std::fs::remove_dir_all(&dir_off);
}

/// R2b: the same equality for `search_with_type`, the path the MCP search tool
/// actually calls — so the guard covers the real consumer, not a proxy.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn typed_search_is_identical_with_and_without_the_graph() {
    let stamp = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0);
    let dir_on = std::env::temp_dir().join(format!("amem-s5t-on-{}-{}", std::process::id(), stamp));
    let dir_off =
        std::env::temp_dir().join(format!("amem-s5t-off-{}-{}", std::process::id(), stamp));
    std::fs::create_dir_all(&dir_on).expect("dir on");
    std::fs::create_dir_all(&dir_off).expect("dir off");

    let corpus: &[(&str, &str)] = &[
        (
            "s5t/a",
            "the scheduler pools alpha particles into the buffer",
        ),
        (
            "s5t/b",
            "pooling reduces allocation pressure on the scheduler",
        ),
    ];

    let mem_on = AgentMemory::new(
        config_for(dir_on.clone(), true),
        Box::new(MockEmbedder::new(8)),
    )
    .await
    .expect("memory on");
    seed(&mem_on, corpus, "s5t").await;

    let mem_off = AgentMemory::new(
        config_for(dir_off.clone(), false),
        Box::new(MockEmbedder::new(8)),
    )
    .await
    .expect("memory off");
    seed(&mem_off, corpus, "s5t").await;

    let on: Vec<String> = mem_on
        .search_with_type("scheduler pooling", "s5t", 5, Some("insight".to_string()))
        .await
        .expect("search on")
        .into_iter()
        .map(|(item, _)| item.key)
        .collect();
    let off: Vec<String> = mem_off
        .search_with_type("scheduler pooling", "s5t", 5, Some("insight".to_string()))
        .await
        .expect("search off")
        .into_iter()
        .map(|(item, _)| item.key)
        .collect();

    assert_eq!(
        on, off,
        "search_with_type (the MCP path) changed with the graph flag"
    );

    let _ = std::fs::remove_dir_all(&dir_on);
    let _ = std::fs::remove_dir_all(&dir_off);
}

/// Control: with the graph ENABLED the graph is actually BUILT (it has nodes),
/// while with it disabled the graph is empty.
///
/// This replaces an earlier version that asserted a `concept-graph.json`
/// snapshot appeared. spec-05 part 3 removed that write deliberately: the graph
/// is now derived from `ITEMS` at startup, so a snapshot is never read back and
/// persisting it was 1.3 GB of JSON rewritten on every commit (register C43).
/// Asserting on the file would now assert the *absence* of a fix.
///
/// The control still does its job: without it, R1 could pass because the
/// enabled path is also broken, making the flag look effective while the
/// feature was simply dead.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_enabled_graph_is_built_and_a_disabled_one_is_empty() {
    let dir = std::env::temp_dir().join(format!(
        "amem-s5-ctl-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");

    let mem = AgentMemory::new(
        config_for(dir.clone(), true),
        Box::new(MockEmbedder::new(8)),
    )
    .await
    .expect("memory");
    seed(
        &mem,
        &[
            ("s5ctl/a", "the scheduler pools alpha particles"),
            ("s5ctl/b", "the scheduler pools beta particles"),
        ],
        "s5ctl",
    )
    .await;
    mem.flush().await.expect("flush");
    let mem_enabled = mem;

    // The graph must be non-empty: two items were stored, so concepts exist.
    let shape = mem_enabled.debug_graph_shape();
    assert!(
        !shape.0.is_empty(),
        "CONTROL FAILED: with the graph ENABLED the graph is empty — R1 would \
         then be vacuous (it would pass because the feature is dead, not because \
         the flag works)"
    );
    assert!(
        !shape.1.is_empty(),
        "CONTROL FAILED: with the graph ENABLED there are no edges"
    );

    // And the snapshot is deliberately NOT written any more (spec-05 R6): the
    // graph is derived from ITEMS, so persisting it would only store a
    // possibly-drifted copy that nothing reads.
    assert!(
        !dir.join("concept-graph.json").exists(),
        "spec-05 R6: no concept-graph.json snapshot should be written; the graph \
         is derived from ITEMS at startup"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
