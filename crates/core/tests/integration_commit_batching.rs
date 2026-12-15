//! Integration tests for Phase 3 (write-path throughput): batched fulltext
//! commits, cached tantivy reader, explicit `flush()` read-after-write
//! consistency, and `Embedder::embed_batch`.
//!
//! Consistency contract under test (see `crates/core/src/README.md`):
//! redb is the source of truth and is durable per `store_insight`; fulltext
//! (tantivy) and concept-graph visibility is deferred to a background commit
//! task (batch of 64 docs or 500 ms, whichever first). `flush()` forces a
//! commit + graph save + reader reload for deterministic read-after-write.

mod test_support;

use std::time::Instant;

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::types::{MemoryScope, Metadata};
use chrono::Utc;

const DIM: usize = 8;

/// The timing and commit-count assertions in this file are sensitive to
/// disk fsync contention from sibling tests in the same binary (each test
/// stores dozens of items, every store is one durable redb transaction).
/// Serialize all tests in this binary so measurements are deterministic.
/// (`tokio::sync::Mutex` — the guard must be `Send` because it is held
/// across `.await` points in multi-threaded tokio tests.)
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn make_memory(name: &str) -> (AgentMemory, std::path::PathBuf) {
    let data_dir = test_support::tmp_workspace(name);
    let memory = open_memory(&data_dir).await;
    (memory, data_dir)
}

async fn open_memory(data_dir: &std::path::Path) -> AgentMemory {
    let config = MemoryConfig {
        data_dir: data_dir.to_path_buf(),
        embedding_dim: DIM,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    AgentMemory::new(config, Box::new(MockEmbedder::new(DIM)))
        .await
        .expect("AgentMemory::new")
}

fn topic_meta(topic: &str) -> Metadata {
    Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp: Utc::now(),
        importance: 0.5,
    }
}

/// Distinct synthetic content per item so BM25 has real terms to index.
fn content_for(i: usize) -> String {
    format!("synthetic insight number {i} covering vectors graphs retrieval and consolidation")
}

/// Storing 100 items must not commit the fulltext index once per document.
///
/// THE BOUND IS THE COMMIT COUNT, NOT THE WALL CLOCK (2026-12-15). It used to be `elapsed < 10s`, and
/// that assertion failed the gate while a sibling project was compiling beside this one: the loop
/// takes ~1.5 s on an idle disk and >10 s under that load. A bound that moves with the machine's load
/// measures the machine, not the code — and it fails exactly as a real regression would, so the two are
/// indistinguishable. The commits are counted instead: before Phase 3 this number was **100** (one per
/// store); batching makes it one per 500 ms window, so `< 100` separates the two on any machine.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_store_100_items_fast() {
    let _serial = SERIAL.lock().await;
    let (memory, _dir) = make_memory("store-100-fast").await;

    let start = Instant::now();
    for i in 0..100 {
        memory
            .store_insight(
                &format!("perf/item-{i}"),
                &content_for(i),
                topic_meta("perf"),
            )
            .await
            .unwrap_or_else(|e| panic!("store_insight({i}) failed: {e}"));
    }
    let elapsed = start.elapsed();
    let during = memory.fulltext_commit_count();

    assert!(
        during < 100,
        "storing 100 items made {during} fulltext commits before any flush — that is \
         one commit per document (batched commits instead: ~elapsed/500 ms, so a handful). \
         The loop took {elapsed:?}."
    );

    memory.flush().await.expect("flush");
    let after = memory.fulltext_commit_count();
    assert!(
        after - during <= 2,
        "one explicit flush made {} fulltext commits after 100 stores (expected exactly 1)",
        after - during
    );
}

/// `flush()` provides deterministic read-after-write consistency: a stored
/// item must be visible to hybrid search immediately after `flush()`
/// returns (fulltext committed, reader reloaded), even though the
/// background commit window (500 ms) has not elapsed.
///
/// One item is below the HNSW calibration threshold (4), so the vector leg
/// contributes nothing — the item must surface via the BM25 leg, proving
/// the fulltext commit + reader reload actually happened.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_flush_makes_items_searchable() {
    let _serial = SERIAL.lock().await;
    let (memory, _dir) = make_memory("flush-searchable").await;

    memory
        .store_insight(
            "flush/item-1",
            "unique zanzibar pangolin retrieval content",
            topic_meta("flush"),
        )
        .await
        .expect("store_insight");

    memory.flush().await.expect("flush");

    let results = memory
        .retrieve_semantic(None, "zanzibar pangolin", 5)
        .await
        .expect("retrieve_semantic");
    let keys: Vec<&str> = results.iter().map(|(i, _)| i.key.as_str()).collect();
    assert!(
        keys.contains(&"flush/item-1"),
        "item stored then flushed must be searchable; got keys: {keys:?}"
    );
}

/// Storing 100 items must produce a small, bounded number of tantivy
/// commits (batch >= 64 docs or 500 ms window), not one commit per
/// document. Before Phase 3 this was exactly 100.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_commit_batching() {
    let _serial = SERIAL.lock().await;
    let (memory, _dir) = make_memory("commit-batching").await;

    let loop_start = Instant::now();
    for i in 0..100 {
        memory
            .store_insight(
                &format!("batch/item-{i}"),
                &content_for(i),
                topic_meta("batch"),
            )
            .await
            .unwrap_or_else(|e| panic!("store_insight({i}) failed: {e}"));
    }
    memory.flush().await.expect("flush");
    let loop_elapsed = loop_start.elapsed();

    // THE BOUND IS DERIVED FROM THE BATCHING DESIGN, NOT FROM ONE MACHINE'S SPEED (2026-12-15).
    // It used to be the literal `<= 4`, from "100 stores take 1.2-1.8 s, so three 500 ms windows plus the flush".
    // That arithmetic is a property of the DISK, not of the code: measured in an `--all-features` gate run the
    // same loop took longer, the timer fired five times, the count was 5, and the check failed — while the
    // batching it exists to protect was working perfectly (5 commits for 100 documents, not 100).
    // So: commits may be one per elapsed 500 ms window, plus the explicit flush, plus one in flight — AND, on
    // any machine and any load, strictly fewer than one per document (the regression this catches: 100).
    let commits = memory.fulltext_commit_count();
    let windows = (loop_elapsed.as_millis() / 500) as usize + 1;
    let allowed = windows + 2;
    assert!(
        commits <= allowed,
        "expected at most {allowed} fulltext commits ({windows} 500 ms windows in {loop_elapsed:?} + flush + 1 \
         in flight) for 100 stores; got {commits}"
    );
    assert!(
        commits < 100,
        "one fulltext commit per document is the pre-Phase-3 behaviour; got {commits} for 100 stores"
    );

    // Sanity: after the flush everything is searchable.
    let results = memory
        .retrieve_semantic(None, &content_for(42), 5)
        .await
        .expect("retrieve_semantic");
    assert!(
        !results.is_empty(),
        "post-flush search returned nothing for a populated index \
         (fulltext commits={commits}, elapsed since the loop began={loop_elapsed:?}). \
         Both lanes empty is the shape of a read landing in a rebuild/swap window, not of a \
         missing document — diagnose before relaxing this."
    );
}

/// `Embedder::embed_batch` must produce exactly the same vectors as
/// per-item `embed` calls (the default impl delegates; overrides must be
/// semantically identical).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_embed_batch_matches_single() {
    let _serial = SERIAL.lock().await;
    use agent_memory_core::embedder::Embedder;

    let embedder = MockEmbedder::new(DIM);
    let texts: Vec<String> = (0..5)
        .map(|i| format!("batch embedding text {i}"))
        .collect();

    let batch = embedder.embed_batch(&texts).await.expect("embed_batch");
    assert_eq!(
        batch.len(),
        texts.len(),
        "embed_batch must return one vector per input"
    );

    for (text, batch_vec) in texts.iter().zip(&batch) {
        let single = embedder.embed(text).await.expect("embed");
        assert_eq!(
            batch_vec, &single,
            "embed_batch result for {text:?} differs from single embed"
        );
    }
}

/// Dropping the `AgentMemory` must flush pending fulltext writes and the
/// concept graph, so a reopened index sees everything stored before the
/// drop (crash-window semantics only apply to an actual crash, not a
/// clean shutdown).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_drop_flushes_or_shutdown_flushes() {
    let _serial = SERIAL.lock().await;
    let (memory, data_dir) = make_memory("drop-flushes").await;

    for i in 0..5 {
        memory
            .store_insight(
                &format!("drop/item-{i}"),
                &content_for(i),
                topic_meta("drop"),
            )
            .await
            .unwrap_or_else(|e| panic!("store_insight({i}) failed: {e}"));
    }

    // No explicit flush: Drop must commit the pending docs.
    drop(memory);

    // Reopen the raw fulltext index and BM25-search it directly — this
    // proves the tantivy commit happened before the process "restart",
    // independent of the vector/redb legs.
    let fulltext = agent_memory_core::fulltext::FulltextIndex::open_or_create(&data_dir)
        .expect("FulltextIndex::open_or_create");
    let hits = fulltext
        .search("consolidation", 10)
        .expect("fulltext search");
    assert!(
        !hits.is_empty(),
        "BM25 search found nothing after drop + reopen — Drop did not commit pending docs"
    );
}
