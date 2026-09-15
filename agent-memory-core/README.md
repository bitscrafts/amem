# agent-memory-core

Pure-Rust library crate: all algorithmic logic for the agent-memory service.
Both `agent-memory-server` (REST) and `agent-memory-mcp` (MCP) depend on this
crate and nothing else — they are thin transport-specific shells.

## Modules

| Module | Status | Description |
|--------|--------|-------------|
| `error.rs` | done | Crate-wide `Error` enum and `Result<T>` alias |
| `config.rs` | done | `MemoryConfig`, `VectorBackendKind` |
| `types.rs` | done | `MemoryItem`, `Metadata`, `MemoryScope` (custom serde) |
| `store/schema.rs` | done | redb table definitions (8 tables) |
| `store/redb_store.rs` | done | CRUD + archive lifecycle, atomic index maintenance |
| `vector/backend.rs` | done | `VectorBackend` trait (the qdrant-ready seam) |
| `vector/hnsw_backend.rs` | done | Embedded HNSW + int8 quantization; calibration dance; soft-delete |
| `vector/qdrant_backend.rs` | stub | Remote Qdrant backend (`qdrant` feature) — skeleton only |
| `fulltext.rs` | done | tantivy BM25: schema, index_item, search, commit |
| `embedder.rs` | done | `Embedder` trait, `MockEmbedder`, `FastEmbedEmbedder` (`fastembed-onnx` feature) |
| `quantize.rs` | done | int8 scalar `QuantizationCodebook`: fit, quantize, dequantize, refit, bincode serialize |
| `graph.rs` | done | `ConceptGraph` (co-occurrence edges), `extract_concepts`, BFS query expansion, atomic JSON snapshot |
| `search.rs` | done | `reciprocal_rank_fusion` (k=60), `temporal_decay_multiplier` (half-life 29.5 days) |
| `consolidate.rs` | done | Decay + Jaccard duplicate merge + conflict scan + archive/grace-period eviction |
| `conflict.rs` | done | Polarity/negation conflict detection via concept intersection + XOR cue scan |
| `memory.rs` | done | `AgentMemory` facade + `MemoryService` trait; full retrieve_semantic, retrieve_related, consolidate |
| `client.rs` | stub | reqwest REST client (`client` feature) — skeleton only |

## Testing

```bash
# Run all tests (35 pass across the full workspace; 1 ignored — see below)
cd crates/agent-memory
cargo test --workspace

# Run only this crate's tests
cargo test -p agent-memory-core

# Include the ignored fastembed integration test (requires ONNX model download)
cargo test -p agent-memory-core -- --include-ignored
```

All test workspaces are created under `_tmp/` — never system `/tmp`.
Tests use `MockEmbedder` (deterministic 8-dim hash embeddings, no ONNX download).
One `#[ignore]` test (`test_fastembed_embedder_produces_correct_dimension`) exercises
`FastEmbedEmbedder` with the real AllMiniLML6V2 model and must be run manually.

**Test breakdown** (35 pass, 1 ignored):

| Test file | Tests | What they cover |
|-----------|-------|-----------------|
| `agent-memory-core/tests/` | 14 | CRUD round-trip, tag filtering, overwrite atomicity, vector search ranking, topic scoping, empty index, graph cross-topic retrieval, decay archival, grace-period eviction, duplicate merge |
| `agent-memory-core/src/search.rs` | 7 | RRF fusion correctness, temporal decay values |
| `agent-memory-core/src/quantize.rs` | 4 | Codebook fit/quantize/dequantize, refit stability |
| `agent-memory-core/src/graph.rs` | 5 | Concept extraction, co-occurrence edges, BFS expansion, atomic snapshot |
| `agent-memory-server/tests/http_smoke.rs` | 3 | Health auth exemption, oneshot route round-trip, ephemeral-port bind |
| `agent-memory-mcp/tests/mcp_smoke.rs` | 3 | Tool health, store+search round-trip, bearer rejection |

## Features

| Feature | What it adds |
|---------|-------------|
| `qdrant` | `QdrantBackend` in `vector/qdrant_backend.rs` |
| `fastembed-onnx` | `FastEmbedEmbedder` in `embedder.rs` |
| `client` | `AgentMemoryClient` in `client.rs` (reqwest REST client) |

## Prior Art

Read-only reference copies used for design inspiration (never compiled/imported):

- `../../docs/agent-memory/prior-art/orki-vector_index.rs.reference`
- `../../docs/agent-memory/prior-art/orki-concept_graph.rs.reference`

See [background.md](../../docs/agent-memory/background.md) for the explicit
prior-art statement.
