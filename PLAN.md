# Agent Memory Service — Implementation Plan

> **HISTORICAL IMPLEMENTATION LOG (2026-07-04 onward).** This file records the staged
> implementation order as it happened and is kept for provenance. Current state lives in
> [`HANDOFF.md`](HANDOFF.md); the documentation catalogue is [`docs/INDEX.md`](docs/INDEX.md);
> the gate is [`docs/ops/XTASK-AND-GATE.md`](docs/ops/XTASK-AND-GATE.md).


> **Status**: Approved plan. The repository currently contains a **skeleton
> only** — every type, trait, and function signature below exists in the
> tree with doc comments and a `todo!()` body. This document is the
> hand-off spec for the LLM/agent that implements the bodies. Work through
> the "Staged Implementation" section in order; each stage should leave
> `cargo check --workspace` (and, once bodies exist, `cargo test --workspace`
> and `cargo clippy --workspace -- -D warnings`) green before moving on.
>
> **Process rule**: this Progress Log is updated and a git commit is made at
> the end of every discrete task in this crate's build-out — never batch
> multiple tasks into one commit. See `ARCHITECTURE.md` for the detailed
> component/data-flow diagrams referenced throughout this plan.

## Progress Log

| Date | Task | Result |
|---|---|---|
| 2026-07-03 | Scaffolding: workspace dirs, docs/agent-memory/, prior-art copies | done |
| 2026-07-03 | `CLAUDE.md` written | done |
| 2026-07-03 | `PLAN.md` written (this file) | done |
| 2026-07-03 | Cargo workspace manifests (3 member crates + workspace root) | done |
| 2026-07-03 | `agent-memory-core` skeleton (all modules, signatures + `todo!()`) | done — `cargo check --workspace` passes on `agent-memory-core` standalone, incl. `qdrant`/`fastembed-onnx`/`client` feature combos |
| 2026-07-03 | Fixed `rmcp` dependency pin (`"0.1"` → `"2"`, `transport-streamable-http-server` feature confirmed to exist only from `rmcp` 2.x) | done |
| 2026-07-03 | `ARCHITECTURE.md` written (mermaid diagrams: topology, module graph, backend seam, write/read/consolidate flows, redb ER schema, deployment) | done |
| 2026-07-03 | `agent-memory-server` skeleton (axum REST shell, all routes/config/state/auth/error, `src/lib.rs` added for testability) | done — `cargo check -p agent-memory-server` passes, zero new warnings |
| 2026-07-04 | `agent-memory-mcp` skeleton (config, tools, main, smoke tests) | done — `cargo check -p agent-memory-mcp` passes |
| 2026-07-04 | `MemoryService` trait seam — decouples REST/MCP layers from `AgentMemory`; `Arc<dyn MemoryService>` in `AppState` and `AgentMemoryTools`; `AgentMemory` implements the trait | done — `cargo check --workspace` passes, zero errors |
| 2026-07-04 | Stage 1 — Core storage: `RedbStore` (all 9 CRUD+lifecycle methods), `AgentMemory::new/store_insight/retrieve_for_topic/retrieve_by_tag`, `ConceptGraph` minimal stubs (new/load/index_item no-op), `store/README.md`; 3 integration tests pass (`test_store_and_retrieve_roundtrip`, `test_retrieve_by_tag_filters_correctly`, `test_store_insight_overwrite_updates_indices_atomically`) | done — `cargo test --workspace` green, `cargo clippy --workspace -- -D warnings` clean |
| 2026-07-04 | Stage 9 — Documentation: `docs/agent-memory/` (README.md SSOT hub, background.md, references.md, experiments.md, findings.md, pipelines/smoke-test.json); crate READMEs (workspace root, agent-memory-core, agent-memory-server — MCP already had one) | done |
| 2026-07-04 | Stage 8 — Containerization: `Containerfile` (multi-stage rust builder -> debian:bookworm-slim runtime, both binaries in one image), `docker-compose.yml` (agent-memory-rest :7420, agent-memory-mcp :7421, shared `./data` bind-mount; Qdrant v1.13.6 as optional `qdrant` profile service on :6333/:6334), `.dockerignore` | done |
| 2026-07-04 | Stage 2 — Embeddings + quantization + HNSW: `QuantizationCodebook` (fit/quantize/dequantize/refit + bincode serialize/deserialize, 4 unit tests); `HnswBackend` real `hnsw_rs` 0.3 integration (pre-calibration pending buffer, `with_calibration` constructor, `flush_pending`, soft-delete on re-insert, over-fetch + cosine sort in `search`, `rebuild`); `AgentMemory::new` wired to `HnswBackend::with_calibration`; skeleton test format-string fixes (`http_smoke.rs`, `mcp_smoke.rs`) | done — 17 tests pass, clippy clean |
| 2026-07-04 | Stage 3 — Full-text + RRF hybrid search: `search.rs` (`reciprocal_rank_fusion` k=60.0 per Cormack 2009; `temporal_decay_multiplier` 0.5^(age_days/29.5), 7 unit tests); `AgentMemory::retrieve_semantic` (embed → vector.search + fulltext.search → RRF → resolve items → temporal decay → topic visibility filter → sort desc → truncate k); 3 integration tests pass (`test_semantic_search_ranks_relevant_item_first`, `test_semantic_search_on_empty_index_returns_empty_not_error`, `test_semantic_search_topic_scoping`) | done — 20 tests pass, clippy clean |
| 2026-07-04 | Stage 4 — Graph expansion: `extract_concepts` (tokenize, stopword filter, bigrams); `ConceptGraph::index_item` (co-occurrence edge increment); `ConceptGraph::remove_item` (decrement + zero-edge prune + orphan prune with swap-remove safety); `ConceptGraph::related` (1-hop neighbours sorted by weight); `ConceptGraph::expand_query` (BFS multi-hop with weight accumulation); `ConceptGraph::save/load` (atomic JSON snapshot via `.tmp` rename); `AgentMemory::retrieve_related` (expand_query 1-hop, relaxed topic=None hybrid fusion for cross-topic retrieval); 5 new unit tests in graph.rs; `test_retrieve_related_surfaces_cross_topic_item_via_graph_expansion` integration test un-ignored and passing | done — 24 tests pass, clippy clean |
| 2026-07-04 | Stage 5 — Consolidation engine: `RedbStore::list_all_keys` (ITEMS table scan for consolidation passes); `ConflictDetector::detect` (concept intersection non-empty AND XOR negation-cue presence) + `ConflictDetector::scan` (O(n^2) pairwise); `consolidate()` free function (4-step: Jaccard duplicate merge + concept intersection grouping, conflict scan per topic, decay-floor archival + vector.remove, grace-period hard-delete eviction); `AgentMemory::consolidate` (delegates to free function + optional HnswBackend quantizer recalibration via re-embed + rebuild); `more_permissive_scope` helper; 3 integration tests un-ignored and passing (decay archival, grace-period eviction two-pass, near-duplicate merge) | done — 27 tests pass, clippy clean |
| 2026-07-04 | Stage 6 — REST server routes: `bearer_auth` middleware (None=passthrough, Some=Authorization:Bearer check); `ApiError::into_response` (NotFound→404, InvalidConfig/BadRequest→400, else→500, JSON body); `build_router` (axum 0.7 `:param` syntax, authenticated sub-router + bare health route merged); all 5 handlers (`store_insight`, `search`, `by_tag`, `trigger_consolidate`, `health`); `construct_memory` (MockEmbedder interim, MemoryConfig from ServerConfig.data_dir); `chrono` dep added to server Cargo.toml; 2 http_smoke tests un-ignored and passing (`test_health_never_requires_auth`, `test_insights_roundtrip_via_oneshot`); port-bind test kept `#[ignore]` | done — 29 tests pass, clippy clean |
| 2026-07-04 | Stage 7 — MCP tool bodies: `store_insight` (scope→MemoryScope, build Metadata + Utc::now, store_insight→JSON); `search_memory` (retrieve_semantic→JSON array with key/content/score/metadata); `retrieve_by_tag` (retrieve_by_tag→JSON array); `consolidate_memory` (build ConsolidateOptions from optional DTO, consolidate→JSON report); `construct_memory` in main.rs (MockEmbedder interim, MemoryConfig from McpConfig.data_dir); unit test `test_health_check_tool` in tools.rs #[cfg(test)] (health_check returns ok + RFC3339 timestamp) | done — 30 tests pass, clippy clean |
| 2026-07-04 | Real embeddings — `FastEmbedEmbedder::new` (fastembed 4.x `TextEmbedding::try_new`, blocking constructor); `FastEmbedEmbedder::default_model` (AllMiniLML6V2, 384-dim, no fastembed dep required by callers); `FastEmbedEmbedder::embed` (`block_in_place` bridge for ONNX sync→async); `#[allow(clippy::result_large_err)]` on impl block; `fastembed-onnx` feature enabled in `crates/server/Cargo.toml` + `crates/mcp/Cargo.toml`; `construct_memory` updated in both binaries (`block_in_place` → `default_model()`); `#[ignore]` fastembed integration test in `embedder.rs` (determinism + 384-dim assertion) | done — 30 tests pass (31 with new #[ignore] fastembed test), clippy clean |
| 2026-07-04 | MCP smoke tests — bearer auth in tool bodies: `exts: rmcp::model::Extensions` parameter added to `store_insight`, `search_memory`, `retrieve_by_tag`, `consolidate_memory`; bearer check via `exts.get::<axum::http::request::Parts>()` (None when called directly in tests → unauthorized when bearer_token is Some); `health_check` unchanged; `crates/mcp/src/lib.rs` + `[lib]` target added for integration test visibility; all 3 `mcp_smoke.rs` tests un-ignored and passing (`test_health_check_tool`, `test_store_and_search_roundtrip`, `test_bearer_token_rejects_unauthorized`) | done — 34 tests pass, 2 ignored (fastembed model download + bind-addr socket), clippy clean |
| 2026-07-04 | REST bind-addr/port test — `test_bind_addr_and_port_from_env` un-ignored; binds `127.0.0.1:0` (OS-assigned ephemeral port), reads `local_addr()`, spawns `axum::serve`, sends raw HTTP GET to `/v1/health` via `tokio::net::TcpStream`, asserts `HTTP/1.1 200` status line | done — 35 tests pass, 1 ignored (fastembed ONNX model download only), clippy clean |
| 2026-07-04 | Deployed to host — Containerfile: `rust:1.88-slim` builder (edition 2024 + transitive dep MSRVs), `g++` for ort/ONNX `libstdc++.so`, `curl` for healthcheck probes in runtime stage, `FASTEMBED_CACHE_DIR=/data/models`; stub lib.rs fix + `touch` for cargo fingerprint refresh after COPY; `depends_on qdrant` removed (podman-compose 1.3.0 doesn't support `required: false`); `CMD-SHELL` healthchecks (podman-compose double-wraps `CMD`); isolated data dirs (`/data/rest`, `/data/mcp`) to avoid redb lock contention; `start_period: 60s` for ONNX model download; both services `healthy` on host, end-to-end store+search verified | done — `agent-memory-rest` :7420 healthy, `agent-memory-mcp` :7421 healthy, semantic search returning correct results |
| 2026-07-06 | `client` feature — `AgentMemoryClient` REST client (`client.rs`): all 5 methods (`store_insight`, `search`, `retrieve_by_tag`, `consolidate`, `health`) implemented with `reqwest` 0.11; `Error::Http(String)` variant added to `error.rs` gated on `#[cfg(feature = "client")]`; verified `cargo check --features crates/core/client` + clippy clean; 35 tests / 1 ignored unchanged | done |
| 2026-07-06 | Fixed `sync-to-remote.sh` rsync `--delete` wipe bug — added `--exclude 'data/'` and `--exclude '_tmp/'` to protect runtime storage (tantivy index, redb files, FASTEMBED model cache) from deletion on sync; re-deployed and re-verified both services on host: all 5 REST routes confirmed working (health, store, search, tag, consolidate); MCP initialize handshake confirmed (protocolVersion 2024-11-05, rmcp 2.1.0) | done |

## Goal

Build a compact, self-contained, pure-Rust persistent memory service for
agentic LLM implementations in this workspace. Reachable both as an embedded
library and as a network service (REST + MCP), deployable to host, with a
robust data lifecycle (hybrid search, decay-based forgetting, quantized
storage).

## Hard Constraint

**`crates/demo-repo/` is never modified, imported, or depended upon.** Its memory
module (originally at
`crates/demo-repo/crates/demo-repo/src/memory/{vector_index.rs,concept_graph.rs}`) was
read-only prior art for design inspiration — every algorithm here is
independently reimplemented. Read-only reference **copies** (not symlinks,
not path references) live at:

- `docs/agent-memory/prior-art/demo-repo-vector_index.rs.reference`
- `docs/agent-memory/prior-art/demo-repo-concept_graph.rs.reference`

These `.reference` files are never compiled and never imported — they exist
purely so a human/LLM implementer can read the prior art without touching
`crates/demo-repo/`. `docs/agent-memory/background.md` documents this explicitly
(credits ideas, confirms no code/dependency sharing). Run `git status
crates/demo-repo/` at any checkpoint — it must always report clean.

## Architecture Summary

| Concern | Choice | Rationale |
|---|---|---|
| Persistent storage | `redb` (pure Rust, ACID, stable format) | Safer than hand-rolled JSON files or `sled` (unmaintained/unstable format) |
| Vector search | `VectorBackend` trait; embedded HNSW (`hnsw_rs`) default, remote Qdrant backend feature-gated | Zero external infra now; qdrant-ready from day one — swapping backend is a config change, not a rewrite |
| Vector compression | Hand-rolled per-dimension int8 scalar quantization (`HnswBackend` path only) | ~4x memory reduction, same technique Qdrant/TurboVec use, no external dependency; `QdrantBackend` uses Qdrant's own quantization instead |
| Full-text search | `tantivy` (real BM25) | Mature, embedded, replaces hand-rolled scoring |
| Graph/relationships | `petgraph` + `petgraph::algo` (dijkstra, k_shortest_path, connected_components) | Keeps graph capability without Neo4j; Neo4j is GPLv3 — algorithmic inspiration only, never its source |
| Embeddings | `fastembed-rs` (ONNX, fully local) | No network call, no API key — maximizes self-containment |
| Retrieval fusion | Reciprocal Rank Fusion (BM25 + vector + graph-expanded vector) + temporal decay multiplier | Matches GraphRAG hybrid findings (+11% NDCG vs vector-only) |
| Data lifecycle | `consolidate()`: importance / merge / decay / eviction, archive-before-hard-delete | Matches 2026 agent-memory consolidation consensus (SSGM, YantrikDB `think()`) |
| REST API | `axum`, bound `0.0.0.0`, optional bearer token | Reachable from Mac + host, simple debugging via curl |
| LLM-agent API | MCP server (`rmcp`), **Streamable HTTP transport** (not stdio) | Native tool-calling for Claude Code / any MCP client; stdio is 1:1 only, unsuitable for a shared multi-agent service |
| Deployment | Containerfile + podman-compose on host, via existing `sync-to-remote.sh` pattern | Reuses proven infra from `research-analyzer`, no new ops tooling |

**Why not gRPC**: no real throughput bottleneck exists here (redb/HNSW/tantivy
calls dominate, not serialization), and gRPC's terse binary schemas are a poor
fit for LLM tool-calling consumers compared to MCP's natural-language-annotated
tool descriptions.

### Qdrant-ready vector backend (explicit design decision)

`vector/backend.rs` defines `VectorBackend`, the only interface the rest of
the crate is allowed to depend on:

```rust
pub trait VectorBackend: Send + Sync {
    fn insert(&self, key: &str, embedding: &[f32]) -> Result<()>;
    fn remove(&self, key: &str) -> Result<()>;
    fn search(&self, query: &[f32], k: usize) -> Result<Vec<(String, f32)>>;
    fn rebuild(&self, items: &[(String, Vec<f32>)]) -> Result<()>;
    fn len(&self) -> usize;
}
```

Two implementations:

- `vector/hnsw_backend.rs::HnswBackend` — always compiled. Embedded `hnsw_rs`
  index, backed by `quantize.rs`'s int8 codebook for storage, default
  backend, zero external infra.
- `vector/qdrant_backend.rs::QdrantBackend` — compiled only behind the
  `qdrant` Cargo feature (optional `qdrant-client` dependency). Talks to a
  remote/self-hosted Qdrant collection. No quantization codebook needed
  (Qdrant handles its own).

`MemoryConfig::vector_backend: VectorBackendKind` selects construction:

```rust
pub enum VectorBackendKind {
    Hnsw,
    #[cfg(feature = "qdrant")]
    Qdrant { url: String, collection: String, api_key: Option<String> },
}
```

`AgentMemory::new` matches on this **once**, at construction, and stores a
`Box<dyn VectorBackend>` (or `Arc<dyn VectorBackend>`). Every other module
(`search.rs`, `consolidate.rs`, REST/MCP handlers) only ever sees the trait
object — never the concrete type. This is what makes "point this deployment
at a Qdrant cluster instead" a config-file change instead of a code change.

## Directory Structure

```
crates/agent-memory/                          # own local Cargo workspace (like crates/demo-repo), NOT a root-workspace member
├── Cargo.toml                                 # [workspace] members = [agent-memory-core, agent-memory-server, agent-memory-mcp]
├── CLAUDE.md                                   # agent instructions (this crate area)
├── PLAN.md                                     # this file
├── Containerfile                               # builds both server + mcp binaries
├── docker-compose.yml                           # two services (rest, mcp) from one image
├── .dockerignore
├── README.md
│
├── crates/core/
│   ├── Cargo.toml                                # [features] qdrant = ["dep:qdrant-client"]
│   ├── README.md
│   └── src/
│       ├── lib.rs
│       ├── error.rs
│       ├── config.rs                             # MemoryConfig { data_dir, embedding_dim, calibration_sample_size, vector_backend }
│       ├── types.rs                              # MemoryItem, MemoryScope, Metadata
│       ├── quantize.rs                           # QuantizationCodebook (fit/quantize/dequantize/refit)
│       ├── store/
│       │   ├── mod.rs
│       │   ├── schema.rs                         # redb TableDefinitions
│       │   └── redb_store.rs                     # CRUD + archive lifecycle, atomic index maintenance
│       ├── vector/
│       │   ├── mod.rs
│       │   ├── backend.rs                        # VectorBackend trait, VectorBackendKind
│       │   ├── hnsw_backend.rs                   # HnswBackend impl (default)
│       │   └── qdrant_backend.rs                 # QdrantBackend impl, #[cfg(feature = "qdrant")]
│       ├── graph.rs                               # ConceptGraph (petgraph), expand_query
│       ├── fulltext.rs                            # tantivy schema/index/BM25
│       ├── embedder.rs                            # Embedder trait, FastEmbedEmbedder, MockEmbedder
│       ├── search.rs                              # RRF fusion + temporal decay
│       ├── consolidate.rs                         # consolidate(): importance/merge/decay/evict
│       ├── conflict.rs                            # polarity/negation-aware conflict detection
│       ├── memory.rs                              # AgentMemory facade (public API)
│       └── client.rs                              # #[cfg(feature="client")] reqwest wrapper for REST
│   └── tests/
│       ├── test_support.rs                        # _tmp/-based workspace helper (never system tmp)
│       ├── integration_store.rs
│       ├── integration_hybrid_search.rs
│       └── integration_consolidate.rs
│
├── crates/server/                          # REST (axum)
│   ├── Cargo.toml
│   ├── README.md
│   └── src/{main.rs,config.rs,state.rs,auth.rs,error.rs,routes/{mod,insights,search,tags,consolidate,health}.rs}
│   └── tests/http_smoke.rs
│
└── crates/mcp/                             # MCP (Streamable HTTP, via rmcp)
    ├── Cargo.toml
    ├── README.md
    └── src/{main.rs,config.rs,tools.rs}          # exposes store_insight/search/tag/consolidate/health as MCP tools
    └── tests/mcp_smoke.rs

docs/agent-memory/
├── README.md            # SSOT hub
├── background.md        # motivation + explicit "prior art, no code shared with demo-repo" statement
├── references.md        # redb, hnsw_rs, tantivy, petgraph, fastembed-rs, qdrant-client, MCP spec, RRF paper
├── experiments.md        # benchmark log (insert throughput, recall@10 quantized vs f32, consolidation runtime)
├── findings.md            # populated as implementation proceeds
├── prior-art/             # read-only reference copies, see Hard Constraint above
│   ├── demo-repo-vector_index.rs.reference
│   └── demo-repo-concept_graph.rs.reference
└── pipelines/
    └── smoke-test.json    # build -> start server+mcp -> curl/tool-call round trip -> teardown
```

## Core Data Model (`crates/core/src/types.rs`)

```rust
pub enum MemoryScope { Topic(String), Global, Shared(Vec<String>) } // custom (de)serialize

pub struct Metadata {
    pub topic: String,
    pub related_topics: Vec<String>,
    pub tags: Vec<String>,
    pub scope: MemoryScope,
    pub timestamp: DateTime<Utc>,
    pub importance: f32,   // [0.0, 1.0], default 0.5
}

pub struct MemoryItem { pub key: String, pub content: String, pub metadata: Metadata }
```

`VectorBackend` trait (`vector/backend.rs`): `insert`, `remove`,
`search(query, k) -> Vec<(key, score)>`, `rebuild`, `len`.
`HnswBackend` implemented always; `QdrantBackend` implemented behind the
`qdrant` feature (see "Qdrant-ready vector backend" above).

`QuantizationCodebook` (`quantize.rs`): per-dimension min/max linear scaling
to int8. First 256 embeddings buffered raw in `PENDING_VECTORS`; codebook fit
once calibration sample size reached, then persisted to `META`.
`consolidate()` can optionally recalibrate. Only used by `HnswBackend`.

## redb Schema

| Table | Key | Value | Purpose |
|---|---|---|---|
| `ITEMS` | item key | `MemoryItem` (bincode) | primary record |
| `VECTORS` | item key | `QuantizedVector { data: Vec<i8> }` | quantized embedding (HnswBackend only) |
| `PENDING_VECTORS` | item key | raw `Vec<f32>` | pre-calibration buffer (HnswBackend only) |
| `ARCHIVE` | item key | `{item, archived_at}` | soft-deleted, grace period before hard delete |
| `TOPIC_INDEX` | topic (multimap) | item key | topic-scope lookup |
| `GLOBAL_KEYS` | item key | unit | global-scope set |
| `SHARED_INDEX` | topic (multimap) | item key | shared-scope lookup |
| `TAG_INDEX` | tag (multimap) | item key | tag lookup |
| `META` | fixed keys | bincode blobs | quant codebook, schema version |

Every write (`store_insight`/`archive`/`delete`) is one atomic
`redb::WriteTransaction` across `ITEMS` + vector table (when `HnswBackend` is
active) + all relevant index tables — indices never drift. When
`QdrantBackend` is active, `VECTORS`/`PENDING_VECTORS` tables are simply
unused; the redb transaction still atomically covers `ITEMS` + index tables,
and the Qdrant upsert happens outside the redb transaction (best-effort with
retry — documented as an eventual-consistency seam in `memory.rs`).

## Public API (`AgentMemory` facade, `memory.rs`)

```rust
async fn store_insight(&self, key: &str, content: &str, metadata: Metadata) -> Result<()>;
async fn retrieve_for_topic(&self, topic: &str, limit: usize) -> Result<Vec<MemoryItem>>;
async fn retrieve_by_tag(&self, tag: &str, limit: usize) -> Result<Vec<MemoryItem>>;
async fn retrieve_semantic(&self, topic: Option<&str>, query: &str, k: usize) -> Result<Vec<(MemoryItem,f64)>>; // RRF hybrid
async fn retrieve_related(&self, topic: &str, query: &str, k: usize) -> Result<Vec<(MemoryItem,f64)>>; // cross-topic
async fn consolidate(&self, opts: ConsolidateOptions) -> Result<ConsolidationReport>;
```

`ConsolidateOptions`: `half_life_days` (29.5 default), `decay_floor` (0.05),
`archive_grace_days` (14.0), `merge_similarity_threshold` (0.95),
`recalibrate_quantizer` (false, ignored when `QdrantBackend` active).
`consolidate()` never hard-deletes directly — always archive first,
hard-delete only after `archive_grace_days`.

## REST API (`agent-memory-server`)

Base `/v1`, bind `0.0.0.0:7420` (configurable via
`AGENT_MEMORY_BIND_ADDR`/`AGENT_MEMORY_BIND_PORT`), optional
`AGENT_MEMORY_BEARER_TOKEN` (all routes except `/v1/health`).

- `POST /v1/memory/{topic}/insights` — store item
- `GET /v1/memory/{topic}/search?q=&k=` — hybrid RRF search
- `GET /v1/memory/{topic}/tag/{tag}` — tag lookup
- `POST /v1/memory/consolidate` — trigger consolidation
- `GET /v1/health` — liveness, never requires auth

JSON shapes: item = `{key, content, tags, related_topics, scope:{type,topics?}, importance}`;
search response includes `score` per item; consolidate response =
`ConsolidationReport` fields.

## MCP API (`agent-memory-mcp`)

**Streamable HTTP transport** via `rmcp` (required for multi-agent concurrent
access — stdio is single-client only), separate port (`7421` default).
Exposes the same operations as MCP tools with natural-language descriptions:
`store_insight`, `search_memory`, `retrieve_by_tag`, `consolidate_memory`,
`health_check`.

Both `agent-memory-server` and `agent-memory-mcp` depend only on
`agent-memory-core` — no coupling between them.

## Deployment

Single `Containerfile` builds both binaries (`cargo build --release
--workspace`). `docker-compose.yml` runs two services from the same image
(`agent-memory-rest` on 7420, `agent-memory-mcp` on 7421), shared `./data`
volume.

host deployment reuses existing tooling, unmodified:

```bash
./.claude/skills/research-evolver/sync-to-remote.sh agent-memory
ssh user@host "cd podman/PROJECTS/on-research/experiments/agent-memory && podman-compose build && podman-compose up -d"
```

Both ports must be exposed on the tailnet/firewall for Mac reachability
(manual one-time step, documented in README, not scripted).

## Staged Implementation

0. Scaffolding — workspace + 3 crate skeletons (**done** — this is the
   current state of the tree)
1. Core storage — `types.rs`, `store/`, basic CRUD (no search yet)
2. Embeddings + quantization + vector search — `embedder.rs`, `quantize.rs`,
   `vector/` (implement `HnswBackend` first; `QdrantBackend` can follow in
   the same stage or be deferred — the trait boundary means it doesn't block
   anything downstream)
3. Full-text + hybrid fusion — `fulltext.rs`, `search.rs`,
   `retrieve_semantic`
4. Graph expansion — `graph.rs`, `retrieve_related`
5. Consolidation engine — `consolidate.rs`, `conflict.rs`
6. REST server — `agent-memory-server` complete
7. MCP server — `agent-memory-mcp` complete
8. Containerization + host deployment — build, compose, sync, verify Mac
   reachability on both ports
9. Documentation — all crate READMEs + `docs/agent-memory/*` (module
   READMEs added as each module in step 1-7 lands, per workspace policy)

## Testing Strategy

- All test workspaces under `_tmp/tests/<name>-<uuid>/` (never system tmp)
  via `test_support.rs`.
- `MockEmbedder` (deterministic) used in all tests to avoid downloading ONNX
  models in CI; one `#[ignore]` test exercises real `FastEmbedEmbedder`.
- `agent-memory-server` tests drive the axum `Router` in-process via
  `tower::ServiceExt::oneshot`; one test binds an ephemeral port to verify
  bind-addr/port config.
- `agent-memory-mcp` tests call tools directly through the MCP server's
  in-process handler.
- Gate before any commit: `cd crates/agent-memory && cargo test --workspace
  && cargo clippy --workspace -- -D warnings`.
- Avoid `cargo build --release` during iteration (check `ps aux | grep
  "cargo build"` first); only release-build once, right before Phase 8's
  container build.

## Critical Files

- `crates/agent-memory/crates/core/src/memory.rs` — public contract,
  wires every module together
- `crates/agent-memory/crates/core/src/store/schema.rs` — redb table
  definitions
- `crates/agent-memory/crates/core/src/quantize.rs` — the one
  genuinely novel algorithm, needs round-trip error unit tests
- `crates/agent-memory/crates/core/src/vector/backend.rs` — the
  qdrant-ready seam; never bypass this trait from outside `vector/`
- `crates/agent-memory/crates/server/src/routes/*.rs` — REST contract
- `crates/agent-memory/crates/mcp/src/tools.rs` — MCP tool
  definitions/descriptions
- `crates/agent-memory/Containerfile` — deployment artifact
- `docs/agent-memory/prior-art/*.reference` — **read-only** reference
  copies, never modified/imported/compiled

## Verification (end-to-end)

1. `cd crates/agent-memory && cargo test --workspace` — all unit/integration
   tests pass
2. `cargo clippy --workspace -- -D warnings` — clean
3. `podman-compose build && podman-compose up -d` locally — both containers
   start
4. `curl -X POST localhost:7420/v1/memory/test/insights -d '{...}'` then
   `curl localhost:7420/v1/memory/test/search?q=...` — round trip returns
   the stored item
5. Call `store_insight` and `search_memory` MCP tools against
   `localhost:7421` via an MCP client (e.g. Claude Code's MCP inspector) —
   confirms tool discovery + invocation works
6. `curl localhost:7420/v1/health` and MCP `health_check` both report OK
7. Sync to host, rebuild remotely, confirm both ports reachable from the Mac
   over the tailnet
8. Confirm `crates/demo-repo/` has zero diff (`git status crates/demo-repo/` clean)
   throughout
9. (Qdrant-ready check) Build with `--features qdrant` on
   `agent-memory-core` and confirm `QdrantBackend` compiles against a
   `VectorBackendKind::Qdrant { .. }` config — this can be validated without
   a running Qdrant instance by unit-testing request construction only, or
   with a running local Qdrant container for a full round trip
