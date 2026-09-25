# agent-memory — Agent Instructions

## What This Crate Is

`crates/agent-memory/` is a compact, self-contained, pure-Rust persistent memory
service for agentic LLM implementations in this workspace. It is reachable both
as an embedded library (`agent-memory-core`) and as a network service
(`agent-memory-server` REST + `agent-memory-mcp` MCP), deployable to lnx.

**Status** (corrected 2026-09-19 — the previous line read "Skeleton only. Every
public type and function signature has been written with doc comments describing
intended behavior; bodies are `todo!()`", which was badly stale): the crate is
**implemented and running in production**. The `agent-memory-rest` /
`agent-memory-mcp` containers on lnx serve Hermes' memory today, and
`cargo test --workspace` passes. The `todo!()` bodies are gone; the only
remaining `todo!()` mentions are in *comments* describing what those bodies were.
Do not treat this as a greenfield skeleton.

Verified 2026-09-19 (test/check lines); **clippy/fmt re-verified 2026-09-25 and now
CLEAN — see the note below**:
- `cargo test --workspace` — green (all suites pass; 1 ignored).
- `cargo check --workspace` — green.
- `cargo clippy --workspace --all-targets` — **0 warnings**. Not 29. The debt
  described here previously is GONE, and `cargo fmt --all -- --check` reports
  **0 hunks** (was 166 across 34 files). Do not treat these numbers as a floor
  to measure against any more.

**The clippy/fmt debt was fixed at its ROOT CAUSE on 2026-09-25, and the old
baselines must not be used again.** How it was fixed matters, because the
tempting fix is the wrong one:

- Twelve `result_large_err` warnings were **one** problem: `crate::Error` was
  **160 bytes** because the `StorageTransaction` variant held a
  `redb::TransactionError`, which is itself 160 bytes (measured with
  `std::mem::size_of`; every other payload is 8–88). Boxing that one payload made
  `Error` **88 bytes** — under the lint's 128-byte threshold — and all twelve
  warnings vanished at once. The fix was NOT `#[allow(clippy::result_large_err)]`:
  the fifteen suppression attributes that had hidden this were **deleted**, and
  clippy stayed at 0, which is the proof they were suppressing nothing.
- **`#[from] Box<T>` does not work for this.** The derive generates
  `From<Box<T>>`, but a `?` at a call site holds a `T`, so `From<T>` must be
  written by hand. Trying it the derived way breaks `?` at every call site —
  verified in a scratch crate before touching `error.rs`.
- The remaining warnings were fixed at their sites (`sort_by_key`,
  `is_multiple_of`, a derived `Default`, `?`, two pairs of parens, one collapsible
  `if`), never by adding an `allow`.

**This is now a standing rule, not a one-time cleanup: clippy and fmt must stay
at ZERO.** A regression is a defect in the change that caused it. The previous
wording ("specs measure against these baselines rather than demanding a clean
tree") is retired — it is how the debt accumulated in the first place, and it
made 29 warnings look normal in the file an agent reads to orient itself.

Full architecture, staged implementation order, and verification checklist:
see [`PLAN.md`](./PLAN.md). Detailed component/data-flow diagrams (mermaid):
see [`ARCHITECTURE.md`](./ARCHITECTURE.md).

Research documentation (motivation, references, experiment log, findings):
see `/projects/docs/agent-memory/` if present, else the workspace docs tree —
the old `../../docs/agent-memory/README.md` path was relative to the original
`crates/agent-memory/` location and no longer resolves from here.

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

`VectorBackend` (`crates/core/src/vector/backend.rs`) is the seam. Two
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

This is a **standalone Cargo workspace** (root `Cargo.toml` in this directory).
It is deliberately **not** a member of any parent workspace — to build:

```bash
cargo check --workspace      # from the repo root
```

### The layout convention (use this for any multi-crate project)

```
<project>/
├── Cargo.toml            workspace manifest (members, shared deps, profiles)
├── crates/
│   ├── core/             package `agent-memory-core`
│   ├── mcp/              package `agent-memory-mcp`
│   └── server/           package `agent-memory-server`  (the `amem` binary)
├── deploy/               install + systemd units
├── docs/                 ops docs (SSOT)
└── specs/                specs (READ-ONLY — see Hard Constraint)
```

Two rules make this work well:

1. **Directory name = short role; package name = full identity.** `crates/core`
   holds package `agent-memory-core`. The directory listing stays readable and
   `cargo -p agent-memory-core` still means something. Set the package name in
   the crate's own `Cargo.toml`; the workspace `members` list uses the *paths*.
2. **Intra-workspace dependencies go through `[workspace.dependencies]`**, not
   per-crate relative paths — so a crate keeps resolving after a move. Crate
   manifests write `agent-memory-core = { workspace = true }`.

**Moving a crate is not purely a relocation.** Tests and benchmarks that reach
the workspace root by walking up from their own crate directory
(`env!("CARGO_MANIFEST_DIR").join("..")`) gain a level and must be updated —
after this move, `../..`. Grep for `CARGO_MANIFEST_DIR` before any such move:

```bash
grep -rn 'CARGO_MANIFEST_DIR' --include='*.rs' crates/
```

Also path-sensitive and easy to miss: `Containerfile` (it hardcodes every crate
path for its dependency-caching stub trick), CI configs, and `deploy/` scripts.

### The three member crates

- `crates/core` — **`agent-memory-core`**: library, zero network/HTTP concerns,
  the entire algorithmic surface (storage, vector, fulltext, graph, fusion,
  consolidation). Optional `client` feature adds a `reqwest`-based REST client
  for other Rust code to consume the service remotely.
- `crates/server` — **`agent-memory-server`**: the **only binary** (`amem`),
  `axum` REST routes **plus** the mounted MCP router. One process, one port,
  one store.
- `crates/mcp` — **`agent-memory-mcp`**: **library only** (no bin). Exposes
  `build_router(memory, bearer_token)`, the single construction seam for the MCP
  tool surface, which `crates/server` merges into its own router over the same
  `Arc<dyn MemoryService>`.

> The `mcp` crate used to be a **second binary on its own port with its own
> store** — an MCP client saw none of the real knowledge. That topology is
> retired; both surfaces now share one store by construction. Full account:
> `docs/ops/RETIRED-two-process-topology.md`.

## Testing Rules (project-wide standard, restated here)

- All test workspaces/data dirs go under `_tmp/` inside this crate
  (`crates/agent-memory/_tmp/...`), never system `/tmp`. Use
  `crates/core/tests/test_support.rs` to construct these paths.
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
cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

Run these from the **workspace root** (`/projects/amem`). The path this section
used to name, `crates/agent-memory/`, **no longer exists** — the crates are
`crates/{core,mcp,server}` since the spec-01 Phase 2 restructure, so the old
command failed for the wrong reason (a missing directory, not a failing gate).
Same defect class as register C27.

**The `-D warnings` gate PASSES as of 2026-09-25 (verified, exit 0).** It could
not before: clippy reported 29 warnings, 20 of which promoted to errors under
`-D warnings`, so this command was guaranteed to fail and the real gate in
practice was the weaker `--workspace` count. Now the strict form is the gate, and
`cargo fmt --all -- --check` is added beside it because fmt is at 0 too.

## Module READMEs

Per workspace policy, every module under `src/` in each of the three crates
must have its own `README.md` once implemented. **All of these now exist**
(corrected 2026-09-19 — this section previously said they did not yet exist in
the skeleton): `crates/core/src/README.md`,
`crates/core/src/llm/README.md`, `crates/core/src/store/README.md`,
`crates/core/src/vector/README.md`, `crates/mcp/src/README.md`,
`crates/server/src/routes/README.md`. Add one when a *new* module appears.

## Operations

Deployment and data-handling docs live in `docs/ops/`:

- **`docs/ops/KNOWLEDGE-PRESERVATION.md`** — **hard rule**: no knowledge may be
  lost. Any change touching the data directory needs a checksum-verified backup
  before, and a verified read-back after. Contains the complete inventory (the
  store is 1.2 GB, and the `.redb` file is only 9 MB of it) and the exact
  verification commands. Read before any data operation.
- `docs/ops/lnx-native-migration-caveats.md` — moving amem off the container to
  a native install on lnx, with the ten caveats that make it non-trivial.
- `docs/ops/LNX-NATIVE-CUTOVER.md` — the runnable step-by-step procedure.

## graphify

This project has a knowledge graph at graphify-out/ with god nodes, community structure, and cross-file relationships.

Rules:
- For codebase questions, first run `graphify query "<question>"` when graphify-out/graph.json exists. Use `graphify path "<A>" "<B>"` for relationships and `graphify explain "<concept>"` for focused concepts. These return a scoped subgraph, usually much smaller than GRAPH_REPORT.md or raw grep output.
- If graphify-out/wiki/index.md exists, use it for broad navigation instead of raw source browsing.
- Read graphify-out/GRAPH_REPORT.md only for broad architecture review or when query/path/explain do not surface enough context.
- After modifying code, run `graphify update .` to keep the graph current (AST-only, no API cost).
