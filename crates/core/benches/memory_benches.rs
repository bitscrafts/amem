// Benchmarks for agent-memory-core core operations: store, semantic search, and consolidation.
//
// Run with: `cargo bench -p agent-memory-core`
//
// These benches are deterministic (seeded RNG, MockEmbedder) and do not require
// network access or ONNX model download. Each bench creates its own isolated
// workspace under `_tmp/bench-<name>/` on first run.

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::consolidate::ConsolidateOptions;
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::types::{MemoryScope, Metadata};
use chrono::Utc;
use criterion::{Criterion, black_box, criterion_group, criterion_main};
use rand::seq::SliceRandom;
use rand::{Rng, SeedableRng};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

// ============================================================================
// Benchmark setup helpers
// ============================================================================

/// Deterministic word list for generating synthetic insights.
/// Kept small to ensure reproducibility and fast generation.
const WORD_LIST: &[&str] = &[
    "architecture",
    "performance",
    "memory",
    "search",
    "retrieval",
    "agent",
    "vector",
    "embedding",
    "graph",
    "knowledge",
    "learning",
    "optimization",
    "pattern",
    "algorithm",
    "data",
    "structure",
    "fusion",
    "ranking",
    "decay",
    "consolidation",
    "topic",
    "insight",
    "research",
    "experiment",
    "benchmark",
];

/// Generate a unique workspace directory for a benchmark run, cleaned before setup.
fn bench_workspace(bench_name: &str, run_id: usize) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("_tmp")
        .join(format!("bench-{}-run-{}", bench_name, run_id));

    // Clean up any previous run
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)
        .unwrap_or_else(|e| panic!("failed to create bench workspace {}: {e}", dir.display()));
    dir
}

/// Generate `n` deterministic synthetic insights using a seeded RNG.
/// Each insight has a unique key, random content (from word list), and metadata.
fn generate_synthetic_insights(count: usize, seed: u64) -> Vec<(String, String, Metadata)> {
    let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
    let mut insights = Vec::with_capacity(count);

    for i in 0..count {
        let key = format!("insight-{:06}", i);

        // Generate content: 3-5 random words joined
        let word_count = rng.gen_range(3..=5);
        let words: Vec<&str> = (0..word_count)
            .map(|_| *WORD_LIST.choose(&mut rng).expect("word list is non-empty"))
            .collect();
        let content = words.join(" ");

        let metadata = Metadata {
            topic: format!("topic-{}", i % 5), // Distribute across 5 topics
            related_topics: vec![],
            tags: vec![format!("tag-{}", i % 3), format!("category-{}", i % 7)],
            scope: MemoryScope::Topic(format!("topic-{}", i % 5)),
            timestamp: Utc::now(),
            importance: 0.5_f32 + ((i as f32 % 0.5) * 1.0), // Range [0.5, 1.0]
        };

        insights.push((key, content, metadata));
    }

    insights
}

// ============================================================================
// Benchmarks
// ============================================================================

fn store_insight_throughput(c: &mut Criterion) {
    // This benchmark measures the cost of storing a single insight into a
    // pre-populated store. We generate a corpus of 1000 items, store them once,
    // then measure the throughput of storing additional items (simulating the
    // incremental cost in a live system).

    c.bench_function("store_insight/throughput", |b| {
        b.iter_batched(
            || {
                let run_id = static_run_counter();
                let data_dir = bench_workspace("store-throughput", run_id);
                let config = MemoryConfig {
                    data_dir,
                    embedding_dim: 384, // Match default (AllMiniLML6V2)
                    calibration_sample_size: 100,
                    vector_backend: VectorBackendKind::Hnsw,
                    concept_graph_enabled: true,
                };
                let embedder = Box::new(MockEmbedder::new(384));

                // Construct and populate the store
                let rt = tokio::runtime::Runtime::new().expect("runtime");
                let memory = rt
                    .block_on(AgentMemory::new(config, embedder))
                    .expect("AgentMemory::new");

                // Pre-populate with 1000 insights
                let insights = generate_synthetic_insights(1000, 42);
                for (key, content, metadata) in &insights {
                    rt.block_on(memory.store_insight(key, content, metadata.clone()))
                        .expect("store_insight setup");
                }

                (rt, memory)
            },
            |(rt, memory)| {
                // Measure: store one additional insight (the 1001st)
                let test_metadata = Metadata {
                    topic: "benchmark-topic".to_string(),
                    related_topics: vec![],
                    tags: vec!["benchmark".to_string()],
                    scope: MemoryScope::Topic("benchmark-topic".to_string()),
                    timestamp: Utc::now(),
                    importance: 0.75,
                };
                rt.block_on(memory.store_insight(
                    "benchmark-key",
                    black_box("benchmark content for throughput measurement"),
                    test_metadata,
                ))
                .expect("store_insight in benchmark");
            },
            criterion::BatchSize::LargeInput,
        );
    });
}

fn retrieve_semantic_1k(c: &mut Criterion) {
    // Measure semantic search latency (vector + BM25 + RRF) against a 1k-item corpus.

    c.bench_function("retrieve_semantic/1k", |b| {
        b.iter_batched(
            || {
                let run_id = static_run_counter();
                let data_dir = bench_workspace("semantic-1k", run_id);
                let config = MemoryConfig {
                    data_dir,
                    embedding_dim: 384,
                    calibration_sample_size: 100,
                    vector_backend: VectorBackendKind::Hnsw,
                    concept_graph_enabled: true,
                };
                let embeder = Box::new(MockEmbedder::new(384));

                let rt = tokio::runtime::Runtime::new().expect("runtime");
                let memory = rt
                    .block_on(AgentMemory::new(config, embeder))
                    .expect("AgentMemory::new");

                // Populate with 1000 insights
                let insights = generate_synthetic_insights(1000, 123);
                for (key, content, metadata) in &insights {
                    rt.block_on(memory.store_insight(key, content, metadata.clone()))
                        .expect("store_insight setup");
                }
                // Phase 3: fulltext commits are batched in the background;
                // flush so the measured search sees the full corpus.
                rt.block_on(memory.flush()).expect("flush setup");

                (rt, memory)
            },
            |(rt, memory)| {
                // Measure: semantic search for k=10 results
                rt.block_on(memory.retrieve_semantic(
                    Some("topic-0"),
                    black_box("vector embedding search optimization"),
                    10,
                ))
                .expect("retrieve_semantic in benchmark");
            },
            criterion::BatchSize::LargeInput,
        );
    });
}

fn retrieve_semantic_10k(c: &mut Criterion) {
    // Measure semantic search latency against a larger 10k-item corpus.

    c.bench_function("retrieve_semantic/10k", |b| {
        b.iter_batched(
            || {
                let run_id = static_run_counter();
                let data_dir = bench_workspace("semantic-10k", run_id);
                let config = MemoryConfig {
                    data_dir,
                    embedding_dim: 384,
                    calibration_sample_size: 100,
                    vector_backend: VectorBackendKind::Hnsw,
                    concept_graph_enabled: true,
                };
                let embedder = Box::new(MockEmbedder::new(384));

                let rt = tokio::runtime::Runtime::new().expect("runtime");
                let memory = rt
                    .block_on(AgentMemory::new(config, embedder))
                    .expect("AgentMemory::new");

                // Populate with 10,000 insights (larger corpus)
                let insights = generate_synthetic_insights(10000, 456);
                for (key, content, metadata) in &insights {
                    rt.block_on(memory.store_insight(key, content, metadata.clone()))
                        .expect("store_insight setup");
                }
                // Phase 3: flush batched fulltext commits before measuring.
                rt.block_on(memory.flush()).expect("flush setup");

                (rt, memory)
            },
            |(rt, memory)| {
                // Measure: semantic search for k=10 results
                rt.block_on(memory.retrieve_semantic(
                    Some("topic-2"),
                    black_box("distributed system performance metrics"),
                    10,
                ))
                .expect("retrieve_semantic in benchmark");
            },
            criterion::BatchSize::LargeInput,
        );
    });
}

fn consolidate_1k(c: &mut Criterion) {
    // Measure the cost of one consolidation pass over a 1k-item corpus.
    // This includes decay, merge candidates detection, and archive writes.

    c.bench_function("consolidate/1k", |b| {
        b.iter_batched(
            || {
                let run_id = static_run_counter();
                let data_dir = bench_workspace("consolidate-1k", run_id);
                let config = MemoryConfig {
                    data_dir,
                    embedding_dim: 384,
                    calibration_sample_size: 100,
                    vector_backend: VectorBackendKind::Hnsw,
                    concept_graph_enabled: true,
                };
                let embedder = Box::new(MockEmbedder::new(384));

                let rt = tokio::runtime::Runtime::new().expect("runtime");
                let memory = rt
                    .block_on(AgentMemory::new(config, embedder))
                    .expect("AgentMemory::new");

                // Populate with 1000 insights
                let insights = generate_synthetic_insights(1000, 789);
                for (key, content, metadata) in &insights {
                    rt.block_on(memory.store_insight(key, content, metadata.clone()))
                        .expect("store_insight setup");
                }
                // Phase 3: flush batched fulltext commits so consolidation
                // starts from a fully visible corpus.
                rt.block_on(memory.flush()).expect("flush setup");

                (rt, memory)
            },
            |(rt, memory)| {
                // Measure: one consolidation pass with default options
                rt.block_on(memory.consolidate(ConsolidateOptions::default()))
                    .expect("consolidate in benchmark");
            },
            criterion::BatchSize::LargeInput,
        );
    });
}

// ============================================================================
// Utilities
// ============================================================================

/// Global counter for unique run IDs (to avoid workspace collisions when
/// criterion runs multiple iterations).
static BENCH_RUN_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn static_run_counter() -> usize {
    BENCH_RUN_COUNTER.fetch_add(1, Ordering::SeqCst)
}

// ============================================================================
// Criterion configuration
// ============================================================================

criterion_group!(
    name = benches;
    config = Criterion::default()
        .sample_size(10) // Small sample size to keep overall runtime reasonable
        .warm_up_time(std::time::Duration::from_secs(1));
    targets =
        store_insight_throughput,
        retrieve_semantic_1k,
        retrieve_semantic_10k,
        consolidate_1k
);

criterion_main!(benches);
