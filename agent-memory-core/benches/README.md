# agent-memory-core Benchmarks

This directory contains criterion-based performance benchmarks for the core memory operations in `agent-memory-core`.

## Running benchmarks

### Local development (quick validation)

To verify benchmarks compile and run a quick sanity check:

```bash
cd crates/agent-memory
cargo check --workspace --benches
cargo clippy --workspace --benches -- -D warnings
```

### Full benchmark suite (remote server)

To run the complete benchmark suite and generate a full criterion report:

```bash
cd crates/agent-memory
cargo bench -p agent-memory-core
```

**⚠️ Important**: Full benchmark runs take time (several minutes depending on sample size and corpus size). Run them on a dedicated remote server to avoid blocking local development.

Results are saved to `target/criterion/` and include HTML reports with statistical analysis and comparison plots.

## Benchmarks

### 1. `store_insight/throughput`

**What it measures**: Cost of storing a single insight into a pre-populated store.

**Setup**: Creates an empty store, pre-populates it with 1,000 synthetic insights, then measures the time to store the 1,001st item.

**Rationale**: Isolates the incremental cost of storage operations in a live system with existing corpus. Pre-population ensures the system is "warmed up" (redb pages resident, HNSW index built, tantivy index committed).

**Metrics**: Time per single `store_insight()` call (in microseconds or milliseconds depending on corpus state).

**Expected behavior**: Should scale linearly with redb transaction overhead and embedding/quantization costs. Vector insertion into HNSW and BM25 indexing time should dominate.

---

### 2. `retrieve_semantic/1k`

**What it measures**: Latency of hybrid semantic search (vector + BM25 + RRF) against a 1,000-item corpus.

**Setup**: Creates a fresh store, populates with exactly 1,000 synthetic insights distributed across 5 topics, seeds a deterministic RNG for reproducible content generation.

**Rationale**: Establishes a baseline for search latency in a small-to-medium corpus. The query is fixed: "vector embedding search optimization" with topic filter `topic-0`, k=10.

**Metrics**: Wall-clock time for `retrieve_semantic(Some("topic-0"), "vector embedding search optimization", 10)` including:
- Embedding the query
- Vector search (HNSW)
- BM25 full-text search
- Reciprocal Rank Fusion
- Temporal decay application
- Final sorting and truncation

**Expected behavior**: Should complete in low double-digit milliseconds (e.g., 5–50 ms) depending on HNSW performance and over-fetch factor.

---

### 3. `retrieve_semantic/10k`

**What it measures**: Semantic search latency at 10x corpus scale (10,000 items).

**Setup**: Identical to `retrieve_semantic/1k` except corpus size is 10,000 items.

**Rationale**: Measures how search latency scales with corpus size. Helps identify O(n) vs. O(log n) behavior in vector indexing and BM25.

**Metrics**: Same as `retrieve_semantic/1k`.

**Expected behavior**: Should increase sub-linearly (HNSW is approximate, so latency typically grows ~O(log n) or O(sqrt(n)) rather than O(n)).

---

### 4. `consolidate/1k`

**What it measures**: Cost of one full consolidation pass over a 1,000-item corpus.

**Setup**: Creates store, populates with 1,000 insights, then runs `consolidate()` with default options.

**Rationale**: Consolidation is the data lifecycle operation (decay, merge, eviction). A single pass over 1,000 items provides a baseline. Consolidation is typically run as an offline task (not on the hot path), so absolute latency is less critical than throughput (items/second).

**Metrics**: Total time for `consolidate(ConsolidateOptions::default())`, including:
- Decay scoring (importance × temporal multiplier)
- Near-duplicate detection (cosine distance in vector space)
- Merge candidate collection
- Archive writes
- (When the `llm` feature is enabled and LLM config is present) LLM-based conflict validation

**Expected behavior**: Should complete in seconds for a 1,000-item corpus. Scales ~O(n log n) or O(n²) depending on merge candidate clustering algorithm.

---

## Corpus generation

All benchmarks use **deterministic, seeded random number generation** to ensure reproducibility:

- **Word list**: Fixed 25 words (e.g., "architecture", "performance", "memory", "search", etc.)
- **Insight generation**: Each insight has a unique key (e.g., `insight-000000`, `insight-000001`, ...), random content (3–5 words from the word list), and deterministic metadata.
- **Topics**: Insights are distributed across 5 topics (`topic-0` through `topic-4`) in round-robin order.
- **RNG seed**: Each benchmark setup uses a fixed seed (e.g., 42, 123, 456) so results are identical across runs.

This design avoids:
- Network access (no real ONNX model downloads)
- Randomness in measurements (seeded RNG ensures identical workload every run)
- Flaky tests (deterministic corpus means no random variation)

---

## Embedding strategy

All benchmarks use [`MockEmbedder`](../src/embedder.rs) (deterministic hash-based embeddings) **not** the real ONNX embedder:

- `MockEmbedder::new(384)` produces fixed 384-dimensional vectors via stable hashing
- Zero network calls, zero model downloads
- Identical embeddings for identical text across runs
- Suitable for measuring storage/retrieval plumbing; does NOT validate semantic quality

**If needed**, a separate `#[ignore]` test in the source tree exercises the real `FastEmbedEmbedder`.

---

## Workspace management

Each benchmark iteration creates its own isolated workspace under:

```
agent-memory-core/_tmp/bench-<name>-run-<id>/
  ├── memory.redb          (redb database)
  ├── tantivy_index/       (full-text search index)
  └── concept_graph.json   (persisted graph)
```

Workspaces are cleaned up between runs to avoid stale state. The `_tmp/` directory is `.gitignore`d and safe to delete at any time.

---

## Recording results

After running `cargo bench -p agent-memory-core`, examine the results:

### View HTML report

```bash
open target/criterion/report/index.html
```

The report includes:
- Baseline measurements for each benchmark
- Throughput (items/sec) and latency (µs, ms, etc.)
- Statistical summaries (mean, stddev, median)
- Comparison plots if multiple runs are recorded

### Log to experiments.md

Update the research documentation with results:

```markdown
## Benchmark: agent-memory-core (Phase 0)

**Date**: YYYY-MM-DD
**System**: [machine specs]
**Build**: `cargo bench -p agent-memory-core`

### Results

| Benchmark | Corpus Size | k | Mean | Stddev | Notes |
|-----------|-------------|---|------|--------|-------|
| `store_insight/throughput` | 1,000 | N/A | 12.3 ms | 0.8 ms | Per-item store cost (embedding + embed index + BM25 + graph) |
| `retrieve_semantic/1k` | 1,000 | 10 | 8.5 ms | 1.2 ms | Hybrid search (vector + BM25 + RRF) |
| `retrieve_semantic/10k` | 10,000 | 10 | 24.1 ms | 3.4 ms | Search scales sub-linearly with HNSW approximation |
| `consolidate/1k` | 1,000 | N/A | 150 ms | 12 ms | Full consolidation pass (decay + merge + archive) |

**Analysis**:
- Storage is dominated by embedding + vector insertion; should optimize with batch embedding if workload permits.
- Search scales well even at 10k items, suggesting HNSW over-fetch tuning is effective.
- Consolidation completes in seconds for 1k items; acceptable for offline/cron task.
```

---

## Criterion features used

- **`criterion` with `features = ["async_tokio"]`**: Required to support async benchmarks
- **`sample_size(10)`**: Small sample count keeps overall runtime reasonable; sufficient for directional measurements
- **`warm_up_time(1s)`**: Brief warm-up avoids cold-start effects
- **`iter_batched()`**: Setup phase (corpus generation) runs outside the timed region; only the measured operation is timed
- **`black_box()`**: Prevents compiler optimizations from eliding workload

---

## Future extensions

1. **Graph expansion benchmarks** (`retrieve_related`): Measure cross-topic query expansion overhead
2. **Corpus scale series**: Run 100, 1k, 10k, 100k item benchmarks to measure scaling behavior
3. **Feature-gated backends**: Benchmark QdrantBackend (remote) vs HnswBackend (embedded) with identical workload
4. **Real embeddings** (`#[ignore]` test): Optionally measure with actual ONNX embedder to account for embedding latency
5. **LLM consolidation** (when `llm` feature is stable): Measure LLM-based conflict detection overhead

---

## Troubleshooting

### Benchmark takes very long

- Reduce `sample_size` in `criterion_group!` (currently 10; can go lower for quick checks)
- Reduce corpus size in individual benchmarks (e.g., 500 items instead of 1,000)
- Run on a faster machine or dedicated benchmark server

### Results vary wildly between runs

- Check for background CPU load (`top`, `Activity Monitor`)
- Ensure consistent filesystem state (flush caches if available)
- Verify seeded RNG is being used correctly (check bench_workspace setup)

### Compilation fails with "criterion" not found

- Ensure `criterion` is in `[dev-dependencies]` with `features = ["async_tokio"]`:
  ```toml
  [dev-dependencies]
  criterion = { version = "0.5", features = ["async_tokio"] }
  ```

### `retrieve_semantic` returns zero results

- Verify the topic filter matches the corpus (e.g., `topic-0` should match 200 items in a 1k corpus with 5 topics)
- Check `MockEmbedder` dimension matches config (both should be 384)
