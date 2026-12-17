# vector — VectorBackend trait and implementations

The `vector` module contains the backend-agnostic approximate nearest-neighbour
(ANN) interface that makes swapping the embedded HNSW index for a remote Qdrant
collection a **configuration change, not a code change**.

## Module layout

```
vector/
├── mod.rs          — re-exports VectorBackend; declares submodules
├── backend.rs      — VectorBackend trait definition (the seam)
├── hnsw_backend.rs — HnswBackend: always-compiled embedded implementation
└── qdrant_backend.rs — QdrantBackend: feature-gated remote implementation
```

## The seam: `VectorBackend` trait

```rust
pub trait VectorBackend: Send + Sync {
    fn insert(&self, key: &str, embedding: &[f32]) -> Result<()>;
    fn remove(&self, key: &str) -> Result<()>;
    fn search(&self, query: &[f32], k: usize) -> Result<Vec<(String, f32)>>;
    fn rebuild(&self, items: &[(String, Vec<f32>)]) -> Result<()>;
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool { self.len() == 0 }
}
```

`AgentMemory::new` matches on `MemoryConfig.vector_backend` exactly **once** at
construction time and stores a `Box<dyn VectorBackend>`. Every other module
(`search.rs`, `consolidate.rs`, the REST and MCP handlers) sees only the trait
object — never the concrete type. Adding a new backend (e.g. `pgvector`) requires
implementing this trait and one match arm in `memory.rs`. No other file changes.

## `HnswBackend` — embedded default

Always compiled. Zero external infrastructure required.

### Storage: int8 scalar quantization (Phase 5 optimization)

Raw `f32` embeddings (typically 384-dim for AllMiniLML6V2) are quantized to `i8`
via `crate::quantize::QuantizationCodebook` before storing in a side map.
Each dimension is mapped linearly across the `[min, max]` range observed in the
calibration sample:

```
quantized = clamp(round((x - min[d]) / step[d]) - 127, i8::MIN, i8::MAX)
```

**Storage layout**:
- **HNSW graph**: stores raw `f32` vectors (ensures accurate cosine similarity for search)
- **Side map**: stores quantized `i8` vectors (384 bytes/item vs 1536 bytes/item for f32)
- **At-rest (redb)**: stores raw `f32` vectors as LE bytes (source of truth for persistence)

This provides ~4x memory reduction for the embedded HNSW index's side map while
preserving search quality (HNSW graph still uses f32 for ANN computation).

On `get_embedding()` (used by consolidate Layer 2), the i8 vector is dequantized
on-the-fly:

```
reconstructed = (quantized[d] + 127) * scale[d] + min[d]
```

The codebook is serialized to `<data_dir>/agent-memory.codebook` via `bincode` so
it persists across restarts. On `rebuild`, the codebook is refit from the new
corpus and all vectors are re-quantized.

### Calibration dance

The first `calibration_sample_size` embeddings are held in a `pending` buffer (raw
`f32`, not yet quantized). Once the buffer fills:

1. `QuantizationCodebook::fit` is called on the pending embeddings.
2. All pending items are flushed into the HNSW graph (quantize → insert).
3. Subsequent inserts go directly to the graph without buffering.

This ensures the codebook is fit from a representative initial distribution before
the graph is populated, reducing quantization error.

### HNSW construction parameters

| Parameter | Value | Rationale |
|-----------|-------|-----------|
| `max_nb_connection` | 16 | Standard moderate connectivity |
| `max_layer` | 16 | Sufficient for ≤ 1M items |
| `ef_construction` | 200 | High recall during index build |
| `ef_search` (baseline) | 64 | High recall at query time |
| `ef_search` (per-query) | `max(64, over_fetch)` | Dynamic floor ensures soft-deleted items don't reduce recall |

**Per-query `ef` policy**: At search time, `ef` is computed as `max(EF_SEARCH, over_fetch)`,
where `over_fetch = (k + deleted_count + 1).max(k * 2)`. This ensures that:
- For typical searches (few deletions), `ef ≈ EF_SEARCH` (baseline performance)
- For searches after heavy deletions, `ef` is boosted minimally to guarantee retrieving
  enough candidates to reach k live results after tombstone filtering
- No 2x inflation or over-fetching beyond what's needed to account for soft-deletes

Similarity metric: **cosine distance** (`DistCosine` from `hnsw_rs`). Scores
returned by `search` are in descending order (higher = more similar).

### Persistence across restarts

The HNSW graph itself is **memory-only** — `hnsw_rs` state is never
serialized. Durability comes from the redb `VECTORS` table (see
`../store/README.md`, "Vector Persistence Contract"):

1. `AgentMemory::store_insight` persists each raw embedding via
   `RedbStore::store_vector` (raw little-endian `f32` bytes) in the same
   logical operation as the item write.
2. `AgentMemory::new` reads all rows back via `RedbStore::all_vectors` and
   calls `VectorBackend::rebuild` with the full corpus, so semantic search
   returns the same top-k results before and after a restart. Corrupt or
   dimension-mismatched rows are skipped with a `tracing::warn!` — startup
   never aborts.
3. Removal paths (`archive_item`, consolidate eviction/merge,
   `hard_delete_item`) delete the `VECTORS` row inside the store's atomic
   transaction, so deletions survive the rebuild too.

Note: `rebuild` refits the quantization codebook from the full persisted
corpus at startup, which is at least as representative as the original
incremental calibration sample.

### Soft-delete on re-insert

`hnsw_rs` does not support in-place mutation. When `insert` is called for a key
that already exists, the old internal HNSW id is added to a `deleted: HashSet`
and a fresh id is assigned. The `deleted` set is filtered at search time
(post-search, before returning results). This is an amortized `O(1)` delete,
traded against a gradually growing search corpus — `rebuild` (called by
`consolidate.rs`) compacts the index and resets the deleted set.

### Memory usage

For a corpus of N 384-dim embeddings:

| Component | Storage | Bytes per item |
|-----------|---------|----------------|
| HNSW graph (f32) | In-memory | 1536 |
| Quantized side map (i8) | In-memory | 384 |
| Codebook (min/max per dim) | Persisted | ~3 KB (shared) |
| Total per item (Phase 5) | ~1920 | (graph + side map) |
| Total per item (before Phase 5) | ~3072 | (graph + raw f32 duplicate) |

**Savings**: Phase 5 optimization eliminates the duplicate f32 side map, reducing
per-item memory by ~1152 bytes. The quantized side map (384 bytes) is a 4x
reduction, and dequantization preserves cosine similarity to >0.97 empirically.

### Thread safety

All mutable state (`hnsw`, `key_to_id`, `id_to_key`, `deleted`, `next_id`,
`pending`, `quantized_embeddings`) is held in a single `RwLock<Inner>`. The
`codebook` is held in a separate `RwLock` to avoid deadlock scenarios when
calibration completes. Reads (`search`, `len`, `get_embedding`) take a read lock;
writes (`insert`, `remove`, `rebuild`) take a write lock.

### Prior art

The incremental-insert-with-soft-delete design is inspired by a read-only reference
copy at `../../docs/agent-memory/prior-art/demo-repo-vector_index.rs.reference`
(relative to the workspace root). `HnswBackend` is an independent reimplementation
that additionally integrates `QuantizationCodebook`. Per the workspace hard
constraint (see `CLAUDE.md`), the reference copy is never compiled or imported.

## `QdrantBackend` — remote (feature-gated)

Only compiled when the `qdrant` cargo feature is enabled:

```toml
agent-memory-core = { path = "agent-memory-core", features = ["qdrant"] }
```

Uses `qdrant-client` to talk to a running Qdrant instance. The URL and collection
are specified in `MemoryConfig.vector_backend`:

```rust
VectorBackendKind::Qdrant {
    url: "http://localhost:6334".to_string(),
    collection: "agent-memory".to_string(),
    api_key: None,
}
```

Qdrant handles quantization natively (its own product quantization is significantly
better than the hand-rolled int8 codebook), so `QdrantBackend` bypasses
`quantize.rs` entirely.

## Configuration

```rust
pub enum VectorBackendKind {
    Hnsw,                               // default, zero external infra
    Qdrant { url, collection, api_key } // feature = "qdrant"
}
```

Set in `MemoryConfig` (from `AGENT_MEMORY_VECTOR_BACKEND` env var):

| `AGENT_MEMORY_VECTOR_BACKEND` | Backend selected |
|-------------------------------|-----------------|
| `hnsw` (default) | `HnswBackend` |
| `qdrant` | `QdrantBackend` (requires `qdrant` feature + running Qdrant) |
