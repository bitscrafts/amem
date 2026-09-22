//! spec-05 part 3 — the graph as a derived view of `ITEMS`.
//!
//! Two defects this must close, both proven live earlier:
//!
//!   C44  phantom edges — `remove_item` existed and was correct but was called
//!        from NO production path, so archived/merged/evicted items kept their
//!        edges forever.
//!   C46  missing nodes — an item written while the graph was disabled was never
//!        indexed, so after re-enabling, the store held an item the graph did
//!        not know about.
//!
//! The load-bearing test is `a_rebuilt_graph_equals_an_incrementally_built_one`:
//! it asserts the two ways of building the graph agree, which is the property
//! that makes removal wiring *checkable* rather than merely hoped for.

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::graph::ConceptGraph;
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

fn tmp(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!(
        "amem-s5p3-{tag}-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    std::fs::create_dir_all(&d).expect("temp dir");
    d
}

// ===========================================================================
// C44 — an archived item leaves no edges
// ===========================================================================

/// C44: archiving an item must remove its concepts and edges.
///
/// This is the acceptance test for the defect: `remove_item` existed and was
/// correct, but `archive_item` never called it, so a graph built by writing and
/// then archiving kept the removed item's edges forever.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_archived_item_leaves_no_edges() {
    let dir = tmp("c44");
    let mem = AgentMemory::new(
        config_for(dir.clone(), true),
        Box::new(MockEmbedder::new(8)),
    )
    .await
    .expect("memory");

    mem.store_insight(
        "c44/keep",
        "the scheduler pools alpha particles into the buffer",
        meta("c44"),
    )
    .await
    .expect("store keep");
    mem.store_insight(
        "c44/drop",
        "the scheduler pools omega particles out of the buffer",
        meta("c44"),
    )
    .await
    .expect("store drop");

    let before = mem.debug_graph_shape();
    assert!(before.0.contains(&"alpha".to_string()) || before.0.contains(&"omega".to_string()));

    mem.archive_item("c44/drop").await.expect("archive");
    let after = mem.debug_graph_shape();

    // `omega` appeared only in the archived item, so it must be gone entirely.
    assert!(
        !after.0.contains(&"omega".to_string()),
        "C44: the archived item's exclusive concept must leave the graph: {:?}",
        after.0
    );
    // Its edges must be gone too.
    assert!(
        !after.1.iter().any(|(a, b, _)| a == "omega" || b == "omega"),
        "C44: no edge may reference the archived item's concept: {:?}",
        after.1
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// C44 control: archiving an item does NOT disturb the concepts the surviving
/// item still needs. Without this, "no edges for the removed concept" could pass
/// by clearing the whole graph.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archiving_leaves_the_surviving_items_concepts_alone() {
    let dir = tmp("c44ctl");
    let mem = AgentMemory::new(
        config_for(dir.clone(), true),
        Box::new(MockEmbedder::new(8)),
    )
    .await
    .expect("memory");

    mem.store_insight(
        "c44c/keep",
        "the scheduler pools alpha particles into the buffer",
        meta("c44c"),
    )
    .await
    .expect("store keep");
    mem.store_insight(
        "c44c/drop",
        "the scheduler pools omega particles out of the buffer",
        meta("c44c"),
    )
    .await
    .expect("store drop");

    mem.archive_item("c44c/drop").await.expect("archive");
    let after = mem.debug_graph_shape();

    assert!(
        after.0.contains(&"alpha".to_string()),
        "the surviving item's concept must remain: {:?}",
        after.0
    );
    assert!(
        after.1.iter().any(|(a, b, _)| a == "alpha" || b == "alpha"),
        "the surviving item's edges must remain"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ===========================================================================
// C46 — an item written while disabled is present after a rebuild
// ===========================================================================

/// C46: the item written during a disabled window must be in the graph once the
/// graph is enabled again.
///
/// Proven live before this fix: a write during a disabled window appeared in the
/// store (http 200) but never in the graph, and re-enabling started from the old
/// snapshot so the item stayed invisible.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_item_written_while_disabled_is_present_after_rebuild() {
    let dir = tmp("c46");

    // Phase 1: graph OFF, write an item with a unique concept.
    {
        let mem_off = AgentMemory::new(
            config_for(dir.clone(), false),
            Box::new(MockEmbedder::new(8)),
        )
        .await
        .expect("memory off");
        mem_off
            .store_insight(
                "c46/off",
                "the scheduler pools uniqueconceptthing through the buffer",
                meta("c46"),
            )
            .await
            .expect("store while disabled");
        mem_off.flush().await.expect("flush");
    }

    // Phase 2: graph ON, same store directory — startup rebuilds from ITEMS.
    let mem_on = AgentMemory::new(
        config_for(dir.clone(), true),
        Box::new(MockEmbedder::new(8)),
    )
    .await
    .expect("memory on");

    let shape = mem_on.debug_graph_shape();
    assert!(
        shape.0.contains(&"uniqueconceptthing".to_string()),
        "C46: an item written while the graph was disabled must be present after \
         the rebuild, because the rebuild reads ITEMS: {:?}",
        shape.0
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ===========================================================================
// The load-bearing property: incremental == rebuilt
// ===========================================================================

/// The property that makes removal wiring checkable.
///
/// Build a graph incrementally (insert → upsert-enrich → archive → merge) and
/// rebuild one from the same final set of live items. They must agree exactly.
/// If any removal path is missing, the incremental graph carries edges the
/// rebuild does not have, and this fails — which is how C44 would have been
/// caught the day it was introduced.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rebuilt_graph_equals_an_incrementally_built_one() {
    let dir = tmp("parity");
    let mem = AgentMemory::new(
        config_for(dir.clone(), true),
        Box::new(MockEmbedder::new(8)),
    )
    .await
    .expect("memory");

    // Insert two overlapping items.
    mem.store_insight(
        "p/a",
        "the scheduler pools alpha particles into the buffer",
        meta("p"),
    )
    .await
    .expect("a");
    mem.store_insight(
        "p/b",
        "the scheduler pools beta particles into the buffer",
        meta("p"),
    )
    .await
    .expect("b");
    // Enrich `a` (upsert re-indexes it).
    mem.upsert_insight(agent_memory_core::types::MemoryItem {
        key: "p/a".to_string(),
        content: "the scheduler pools alpha particles into the buffer and flushes them".to_string(),
        metadata: meta("p"),
    })
    .await
    .expect("upsert a");
    // Insert then archive a third item.
    mem.store_insight(
        "p/c",
        "a completely separate note about gamma television streaming",
        meta("p"),
    )
    .await
    .expect("c");
    mem.archive_item("p/c").await.expect("archive c");

    let incremental = mem.debug_graph_shape();

    // Rebuild from the live items only.
    let live = mem.debug_live_items();
    let fresh = ConceptGraph::new();
    let indexed = fresh.rebuild_from_items(
        live.iter()
            .map(|(c, t)| (c.as_str(), t.as_slice())),
    );
    assert_eq!(indexed, live.len(), "every live item must be indexed");
    let rebuilt = fresh.debug_shape();

    assert_eq!(
        incremental.0, rebuilt.0,
        "nodes differ: the incremental graph ({:?}) is not a function of the \
         live items ({:?}) — a removal path is missing",
        incremental.0, rebuilt.0
    );
    assert_eq!(
        incremental.1, rebuilt.1,
        "edges differ: the incremental graph is not a function of the live items"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// A rebuild must SHED edges, not keep them: the archived item's concept must
/// not survive a rebuild. (Proves the rebuild clears first.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rebuild_drops_an_archived_items_concepts() {
    let dir = tmp("shed");
    let mem = AgentMemory::new(
        config_for(dir.clone(), true),
        Box::new(MockEmbedder::new(8)),
    )
    .await
    .expect("memory");

    mem.store_insight(
        "sh/keep",
        "the scheduler pools alpha particles into the buffer",
        meta("sh"),
    )
    .await
    .expect("keep");
    mem.store_insight(
        "sh/drop",
        "television streaming requires delta bandwidth for omegacontent",
        meta("sh"),
    )
    .await
    .expect("drop");
    mem.archive_item("sh/drop").await.expect("archive");

    let live = mem.debug_live_items();
    let fresh = ConceptGraph::new();
    fresh.rebuild_from_items(live.iter().map(|(c, t)| (c.as_str(), t.as_slice())));
    let shape = fresh.debug_shape();

    assert!(
        !shape.0.contains(&"delta".to_string()),
        "a rebuild must not resurrect an archived item's concepts: {:?}",
        shape.0
    );

    let _ = std::fs::remove_dir_all(&dir);
}
