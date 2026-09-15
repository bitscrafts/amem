# agent-memory — Agent Instructions

## What This Crate Is

`crates/agent-memory/` is a compact, self-contained, pure-Rust persistent memory
service for agentic LLM implementations in this workspace. It is reachable both
as an embedded library (`agent-memory-core`) and as a network service
(`agent-memory-server` REST + `agent-memory-mcp` MCP), deployable to lnx.

**Status**: Skeleton only. Every public type and function signature has been
written with doc comments describing intended behavior; bodies are `todo!()`.
This crate is a hand-off target for implementation by an LLM coding agent
following `PLAN.md`.

Full architecture, staged implementation order, and verification checklist:
see [`PLAN.md`](./PLAN.md). Detailed component/data-flow diagrams (mermaid):
see [`ARCHITECTURE.md`](./ARCHITECTURE.md).

Research documentation (motivation, references, experiment log, findings):
see [`../../docs/agent-memory/README.md`](../../docs/agent-memory/README.md).

## Hard Constraint — Read This First

**`crates/orki/` is never modified, imported, or depended upon.** No path
dependency, no `use orki::...`, no symlink, no `include!()`. Nothing in this
crate may reference a `crates/orki/...` path — not even in a doc comment.

Orki's memory module (`vector_index.rs`, `concept_graph.rs`) was used as prior
art for design inspiration only. Read-only reference copies (never compiled,
never imported) live at:

- `../../docs/agent-memory/prior-art/orki-vector_index.rs.reference`
- `../../docs/agent-memory/prior-art/orki-concept_graph.rs.reference`

Every algorithm in this crate is **independently reimplemented**. When citing
prior art in a doc comment, cite the local `.reference` copy above — never a
`crates/orki/` path. `docs/agent-memory/background.md` documents this
explicitly (credits ideas, confirms no code/dependency sharing).

Verify at any point with `git status crates/orki/` — it must always be clean.

## Architecture Summary

| Concern | Choice | Rationale |
|---|---|---|
| Persistent storage | `redb` (pure Rust, ACID, stable format) | Safer than hand-rolled JSON files or `sled` (unmaintained/unstable format) |
| Vector search | `VectorBackend` trait; `HnswBackend` (embedded, default) + `QdrantBackend` (remote, feature-gated, qdrant-ready from day one) | Zero external infra required now; swapping to Qdrant later is a config change, not a rewrite |
| Vector compression | Hand-rolled per-dimension int8 scalar quantization (`quantize.rs`) | ~4x memory reduction for the embedded `HnswBackend` path; not needed when `QdrantBackend` is active (Qdrant has its own quantization) |
| Full-text search | `tantivy` (real BM25) | Mature, embedded, replaces hand-rolled scoring |
| Graph/relationships | `petgraph` + `petgraph::algo` | Keeps graph capability without Neo4j (GPLv3 — algorithmic inspiration only, never its source) |
| Embeddings | `fastembed-rs` (ONNX, fully local) | No network call, no API key |
| Retrieval fusion | Reciprocal Rank Fusion (BM25 + vector + graph-expanded vector) + temporal decay multiplier | Matches GraphRAG hybrid findings |
| Data lifecycle | `consolidate()`: importance / merge / decay / eviction, archive-before-hard-delete | Matches 2026 agent-memory consolidation consensus |
| REST API | `axum`, bound `0.0.0.0`, optional bearer token | Reachable from Mac + lnx |
| LLM-agent API | MCP server via `rmcp`, **Streamable HTTP transport** (not stdio) | Native tool-calling; stdio is 1:1 only, unsuitable for a shared multi-agent service |
| Deployment | Containerfile + podman-compose on lnx, via existing `sync-to-remote.sh` pattern | Reuses proven infra from `research-analyzer` |

### Qdrant-ready design

`VectorBackend` (`agent-memory-core/src/vector/backend.rs`) is the seam. Two
implementations exist from the start:

- `HnswBackend` (`vector/hnsw_backend.rs`) — always compiled, embedded `hnsw_rs`
  index + `quantize.rs` int8 codebook. Default backend, zero external infra.
- `QdrantBackend` (`vector/qdrant_backend.rs`) — compiled only behind the
  `qdrant` cargo feature (optional `qdrant-client` dependency, mirroring the
  pattern already used in `crates/orki/crates/orki/Cargo.toml`'s own `qdrant`
  feature — read-only inspiration, not a shared dependency declaration).

`MemoryConfig.vector_backend: VectorBackendKind` (`Hnsw { .. } | Qdrant { url,
collection, api_key }`) selects which implementation `AgentMemory::new`
constructs. Application code (`memory.rs`, `search.rs`, REST/MCP handlers)
talks only to the `VectorBackend` trait and must never match on the concrete
backend type. This means switching a deployment from embedded HNSW to a
remote Qdrant cluster is a config change, not a code change.

## Workspace Layout

This is a **standalone Cargo workspace** (`crates/agent-memory/Cargo.toml`),
like `crates/orki/`. It is deliberately **not** a member of the root
`Cargo.toml` workspace — to build:

```bash
cd crates/agent-memory && cargo check --workspace
```

Three member crates:

- `agent-memory-core` — library, zero network/HTTP concerns, the entire
  algorithmic surface (storage, vector, fulltext, graph, fusion,
  consolidation). Optional `client` feature adds a `reqwest`-based REST
  client for other Rust code in this workspace to consume the service
  remotely.
- `agent-memory-server` — thin `axum` binary depending only on
  `agent-memory-core`.
- `agent-memory-mcp` — thin `rmcp` binary depending only on
  `agent-memory-core`. No coupling between `agent-memory-server` and
  `agent-memory-mcp`.

## Testing Rules (project-wide standard, restated here)

- All test workspaces/data dirs go under `_tmp/` inside this crate
  (`crates/agent-memory/_tmp/...`), never system `/tmp`. Use
  `agent-memory-core/tests/test_support.rs` to construct these paths.
- Use `MockEmbedder` (deterministic, in `embedder.rs`) in all tests to avoid
  downloading ONNX models in CI. Exactly one `#[ignore]` test should exercise
  the real `FastEmbedEmbedder`.
- `agent-memory-server` route tests drive the `axum::Router` in-process via
  `tower::ServiceExt::oneshot` — no real socket bind except the one dedicated
  bind-addr/port config test.
- `agent-memory-mcp` tests call tool handlers directly through the in-process
  MCP server handler, not over a real HTTP connection.

## Build Discipline (inherits root `~/.claude/CLAUDE.md` rule)

Full `cargo build --release` on this machine is slow (20-40+ minutes) and
must be avoided during iteration:

1. Check for a running build first: `ps aux | grep "cargo build"`.
2. Prefer `cargo check --workspace` and `cargo clippy --workspace -- -D
   warnings` while iterating.
3. Only run `cargo build --release --workspace` once, immediately before the
   Stage 8 container build.

Commit gate before any commit in this crate:

```bash
cd crates/agent-memory && cargo test --workspace && cargo clippy --workspace -- -D warnings
```

## Module READMEs

Per workspace policy, every module under `src/` in each of the three crates
must have its own `README.md` once implemented (`agent-memory-core/src/store/README.md`,
`agent-memory-core/src/vector/README.md`, `agent-memory-server/src/routes/README.md`,
etc). These do not exist yet in the skeleton — add them as each module is
implemented, not before (an empty/placeholder README for an empty module is
noise).
