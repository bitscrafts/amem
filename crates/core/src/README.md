# agent-memory-core — `src/` Module Overview

This directory contains the entire algorithmic surface of the agent-memory
library: storage, vector search, full-text search, concept graph, retrieval
fusion, and consolidation. Network concerns (REST, MCP) live in the sibling
`agent-memory-server` and `agent-memory-mcp` crates.

## Module Map

| Module | Responsibility |
|---|---|
| `memory.rs` | `AgentMemory` facade: store/retrieve/consolidate orchestration, background fulltext commit task, `flush()` |
| `store/` | `redb`-backed persistent storage (source of truth). See `store/README.md` |
| `vector/` | `VectorBackend` trait, embedded HNSW backend, optional Qdrant backend. See `vector/README.md` |
| `fulltext.rs` | `FulltextIndex`: tantivy BM25 leg of hybrid retrieval, cached reader, batched commits |
| `graph.rs` | `ConceptGraph`: petgraph co-occurrence graph for graph-expanded retrieval |
| `search.rs` | Reciprocal Rank Fusion (BM25 + vector + graph legs) + temporal decay |
| `consolidate.rs` | Decay, duplicate merge, archival lifecycle |
| `embedder.rs` | `Embedder` trait (`embed`, `embed_batch`), `MockEmbedder`, feature-gated `FastEmbedEmbedder` |
| `quantize.rs` | int8 scalar quantization for the embedded HNSW path |
| `conflict.rs` | Contradiction detection between stored insights |
| `llm/` | Optional LLM-assisted operations. See `llm/README.md` |
| `types.rs`, `config.rs`, `error.rs`, `client.rs` | Shared types, configuration, error enum, optional REST client |

## Write-Path Consistency Contract (Phase 3)

`AgentMemory::store_insight` touches four indexes with **different durability
and visibility guarantees**:

```mermaid
flowchart LR
    SI[store_insight] --> R[(redb ITEMS+VECTORS\none txn, fsync)]
    SI --> H[HNSW insert\nin-memory, rebuilt on open]
    SI --> T[tantivy add_document\nbuffered, NOT committed]
    SI --> G[graph index\nin-memory, NOT saved]
    BG[background commit task] -->|">= 64 docs OR 500 ms"| C[tantivy commit + reader reload\n+ graph save]
    F["flush()"] --> C
    D[Drop] --> C
```

The rules:

1. **redb is the source of truth.** Every `store_insight` performs exactly one
   durable (fsync'd) redb write transaction covering both the item and its
   embedding (`RedbStore::store_item_with_vector`). Once `store_insight`
   returns `Ok`, the item survives a crash.

2. **Fulltext (tantivy) and concept-graph visibility is deferred.** Documents
   are added to the tantivy writer buffer and the in-memory graph in the hot
   path, but the expensive durable step — `tantivy` commit (segment
   serialization + fsync) and `graph.save()` — runs in a **background tokio
   task** owned by `AgentMemory`. The task commits when **either** 64 pending
   documents have accumulated **or** 500 ms have elapsed since the first
   uncommitted document, whichever comes first (`COMMIT_BATCH_SIZE` /
   `COMMIT_WINDOW` in `memory.rs`).

3. **Crash window.** If the process crashes (not a clean drop), up to 500 ms
   of fulltext/graph *visibility* may be lost. No data is lost: redb still
   holds the items; the BM25/graph entries for them are simply absent until
   re-indexed. This is the deliberate trade for removing a per-document
   tantivy commit + fsync from the hot path (~230 ms/store before Phase 3,
   ~17 ms/store after, dominated by the redb fsync).

4. **Read-after-write: call `flush()`.** `AgentMemory::flush()` forces a
   tantivy commit, reloads the cached reader, and saves the graph before
   returning. Tests and any caller needing deterministic
   store-then-search semantics must call it. Searches without `flush()` see
   results at most 500 ms stale.

5. **Clean shutdown flushes.** `Drop for AgentMemory` aborts the background
   task and performs a final synchronous commit + graph save, so a clean
   shutdown loses nothing.

6. **Reader caching.** `FulltextIndex` holds one long-lived `IndexReader`
   with `ReloadPolicy::Manual`, reloaded explicitly inside
   `FulltextIndex::commit()`. This makes post-commit visibility
   deterministic and keeps `search()` from re-opening segments per query.

## Concurrency Notes

- The background commit task is coordinated via an `Arc<AtomicUsize>`
  pending-document counter and a `tokio::sync::Notify`. The counter is
  claimed with `swap(0)` so `flush()` and the background task never
  double-commit the same batch; the tantivy writer mutex serializes the
  commits themselves.
- Synchronous index work inside async methods (redb txn, HNSW insert,
  tantivy add, graph index) is bridged with `tokio::task::block_in_place`;
  background commits use `spawn_blocking`. `Drop` uses plain synchronous
  calls because it may run outside a runtime.

## Condensations (spec-08)

`crate::condense` defines a **condensation**: an ordinary `MemoryItem`, keyed
`condensed/<original key>` and tagged `type:condensed` +
`condensed-from:<original key>`, that stands in for an evicted archived body.
It is written through `AgentMemory::store_insight` like any other item — the
same G6 shape as spec-07's synthesis — so it is fully retrievable, never a
new table or a new field on a bincode-stored type. `AgentMemory::run_eviction`
is the **only** path in this crate that permanently deletes anything, and it
only does so after a condensation has been written AND proven durable in
**both** redb and the fulltext index (`crate::condense::condensation_proven`).
Condensations are excluded from every consolidation input (lint, merge,
conflict scan, re-scoring, type backfill, decay archival, and synthesis
clustering) — see `crate::condense`'s module doc and `AgentMemory::
run_eviction`'s doc comment for the full ordering and its failure-mode
rationale.
