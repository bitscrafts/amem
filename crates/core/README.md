# agent-memory-core

Pure-Rust library: all storage, indexing, retrieval, consolidation and graph logic for the
agent-memory service. `agent-memory-server`, `agent-memory-mcp` and the standalone `xtask`
depend on this crate; it depends on **no** workspace crate (it is the bottom of the DAG,
enforced by `cargo xtask deps-check`).

## Modules (by folder)

- `store/` — redb schema (items, vectors, pending_vectors, archive, archive_versions, indexes,
  meta, usage, graph tables) and `RedbStore` CRUD/archive lifecycle
- `vector/` — `VectorBackend` trait, embedded HNSW with int8 quantization, cache dump/restore,
  rebuild journal/replay, Qdrant skeleton (`qdrant` feature)
- `fulltext.rs`, `embedder.rs`, `config.rs`, `types.rs`, `error.rs` — BM25 index,
  `Embedder` trait (`MockEmbedder`, ONNX via `fastembed-onnx`), configuration, data types
- `memory.rs`, `search`, `graph*.rs`, `graph_retrieval*`, `entity_*.rs`, `code_index*.rs`,
  `condense.rs`, `synthesis.rs`, `conflict.rs`, `eval.rs`, `grade_gate.rs` — the `AgentMemory`
  facade, hybrid retrieval, entity/code graphs, graph lanes, condensation, synthesis
- `consolidate.rs`, `maintenance.rs` — consolidation passes (merge, conflict, decay/archive,
  rescore, type inference) and maintenance lease/backup
- `llm/` — optional LLM clients (`llm` feature): conflict validation, synthesis enhancers
- `telemetry.rs` — telemetry key predicate and `AGENT_MEMORY_TELEMETRY` switch

Files approaching the 450-line limit are split into folder modules or `include!` parts
(`<stem>_parts/partNN.rs`); the rule is enforced by `cargo xtask lint-files` (baseline empty).

## Features

`entity-graph`, `code-index` (implies `entity-graph`), `qdrant`, `fastembed-onnx`, `client`,
`llm`. All are off by default except what the server selects.

## Test

```bash
cargo test -p agent-memory-core --all-features --no-fail-fast
cargo test -p agent-memory-core --all-features --lib
```

Integration tests live in `tests/<name>/main.rs` + `partN.rs` (each ≤450 lines); inline unit
tests live in `<file>/tests/{mod.rs,partN.rs}` behind `#[cfg(test)] mod tests;`.
