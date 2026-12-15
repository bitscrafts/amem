//! The promise of spec-29 item 1: the service answers **before** its semantic index exists.
//!
//! Measured cost of not having this (2026-12-13): every restart was a full outage for the length of the rebuild —
//! 326 s with the parallel insert, ~56 minutes before it. The fix is ordering, not speed: bind the listener, serve what
//! can be served (BM25), and build the index behind it — while saying so, because a caller that cannot tell "degraded"
//! from "broken" will read a correct-but-incomplete answer as a complete one.

use std::path::PathBuf;

use agent_memory_core::{
    AgentMemory, IndexPhase,
    config::{MemoryConfig, VectorBackendKind},
    embedder::MockEmbedder,
    types::{MemoryScope, Metadata},
};
use chrono::Utc;

/// The store needs a topic and a timestamp; nothing here depends on either.
fn meta() -> Metadata {
    Metadata {
        topic: "workspace".to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic("workspace".to_string()),
        timestamp: Utc::now(),
        importance: 0.5,
    }
}

/// A UNIQUE directory per run (2026-12-15). This used to be `<repo>/_tmp/deferred-boot-<tag>`, wiped at start, so two
/// instances of this suite — the gate on one side, a developer's or another agent's run on the other — shared one
/// tantivy index and the loser died with `Fulltext(ErrorInThread("An index writer was killed"))`, which reads like a
/// storage bug and is not. Measured: that failure appeared in a gate run while a second `cargo test` was in flight, and
/// vanished when the same test ran alone. Unique directories are also the crate's own rule — see `test_support`'s C64
/// note, where shared, uncleaned directories cost 7.3 GB.
fn tmp_dir(tag: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("_tmp")
        .join(format!("deferred-boot-{tag}-{}", uuid::Uuid::new_v4()))
}

fn config(data_dir: PathBuf) -> MemoryConfig {
    MemoryConfig {
        data_dir,
        vector_backend: VectorBackendKind::Hnsw,
        embedding_dim: 384,
        calibration_sample_size: 4,
        ..Default::default()
    }
}

/// The two phases, and the fact that a search works in BOTH of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queries_are_answered_while_the_index_is_still_building() {
    let dir = tmp_dir("answers");
    std::fs::create_dir_all(&dir).expect("create dir");

    // Populate a store the ordinary way, then drop it: the persisted vectors are what the next boot must rebuild.
    {
        let memory = AgentMemory::new(config(dir.clone()), Box::new(MockEmbedder::new(384)))
            .await
            .expect("first construction");
        for i in 0..6 {
            memory
                .store_insight(
                    &format!("key-{i}"),
                    &format!("the rebuild must not stop the service answering number {i}"),
                    meta(),
                )
                .await
                .expect("store");
        }
    }

    // Boot the deferred way — exactly the shape `main.rs` now uses.
    let (memory, pending) =
        AgentMemory::new_deferring_rebuild(config(dir.clone()), Box::new(MockEmbedder::new(384)))
            .await
            .expect("deferred construction");

    // 1. the phase is honest BEFORE the rebuild: nothing may claim a hybrid index it does not have yet
    assert_eq!(
        memory.index_phase(),
        IndexPhase::Building,
        "a deferred construction must report `building` until the rebuild completes"
    );
    assert!(
        !pending.is_empty(),
        "the store had vectors, so there must be something to rebuild"
    );

    // 2. and a query still answers: this is the whole point — BM25 alone is a correct, if narrower, answer
    // The acceptance is that the request is SERVED, not that it is non-empty: tantivy commits are batched in the
    // background (spec-03), so freshly written items are not yet visible to BM25 at this instant — an emptiness that
    // predates this change and has nothing to do with the index phase. What must never happen is an error, because
    // that is what "the service is down for the length of its rebuild" looked like from a caller's seat.
    let during = memory
        .retrieve_for_topic("workspace", 5)
        .await
        .expect("retrieval must not fail while the index builds");
    let _ = during;

    // 3. after the rebuild the phase flips, and the same call still answers
    memory.rebuild_index(pending).await.expect("rebuild");
    assert_eq!(
        memory.index_phase(),
        IndexPhase::Ready,
        "the phase must flip to ready when the rebuild completes"
    );
    let after = memory
        .retrieve_for_topic("workspace", 5)
        .await
        .expect("retrieval after the rebuild");
    let _ = after; // same commit-batching caveat as above: served, not necessarily non-empty

    // One redb file admits one handle: close the deferred instance before opening the same store again.
    drop(memory);

    // Control: the inline path (still used by tests and by any caller that wants the old behaviour) is READY at once.
    let inline = AgentMemory::new(config(dir), Box::new(MockEmbedder::new(384)))
        .await
        .expect("inline construction");
    assert_eq!(
        inline.index_phase(),
        IndexPhase::Ready,
        "a construction that builds inline must report `ready` immediately — the phase is a fact, not a default"
    );
}
