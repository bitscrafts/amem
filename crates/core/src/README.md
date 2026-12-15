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

## Graph-lane multi-hop traversal (spec-26)

`graph_retrieval.rs`'s `graph_lane_items_with` bounds traversal beyond the
seeds `entity_reader::context_for_query` already selects: hop 1 is exactly
those seeds' own `.items` (never capped, so `hops == 1` reproduces the
original `graph_lane_items` byte-for-byte); hops 2 and 3 follow `relations`
(undirected) out from the previous hop's frontier. Four caps bound the
traversal so it cannot explode across a hub-heavy graph — measured directly:
two hops reach a p90 of 787 of the corpus's 1187 items —
`per_entity_fanout` (8, each frontier entity follows at most this many
neighbours, ranked by evidence-item count then specificity then key),
`frontier_cap` (48, each hop's new frontier is capped after that ranking),
`hub_item_limit` (25, an entity above this still bridges the next hop but
contributes no items of its own), and `max_extra_candidates` (200, every
hop->=2 candidate item combined). Every cap firing increments a counter on
`LaneStats`, returned alongside the items — a capped result with all-zero
counters would look like a complete answer, which is exactly the failure
mode the counters exist to catch. `RelationRecord::strength` is never read
by this traversal: it is a saturated LLM-emitted value (75.6% of extracted
relations sit at 0.8-0.9) and carries almost no ranking signal.

`DEFAULT_HOPS` (currently `1`, i.e. today's one-hop behaviour, served
byte-for-byte) is decided by a frozen rule (spec-26 R12), not by taste: a
hop count is promoted only if its measured G5 CLEAN and ALL order-averaged
gains both clear the `+0.50` bar AND beat `hops=1`'s CLEAN gain by at least
`+0.10` (a margin sized against the ~2.3x latency cost an extra hop adds and
against what a 40-question sample can actually resolve). See
`specs/26h-default-hops.py` for the measured table and the constant's
current value's justification.

## Graph-lane relation matching (spec-27)

`graph_retrieval.rs`'s `match_relations` makes a relation a retrieval target
by its own text — the high-level half of LightRAG's two-level retrieval; the
entity lane above is the low-level half. A relation's match text is the token
set of its normalised description plus its `source`/`target` keys (and their
tokens), so "what connects X to Y" matches the X→Y relation on its endpoints
alone. A relation matches only when at least `relation_min_terms` (2)
distinct query terms are in it, after terms whose relation document
frequency exceeds `relation_max_term_df_share` (2% of all relations) are
dropped as too common; `min_terms = 1` matched 9 of 10 off-topic queries in
spec-27's emulation, `2` matched none. Matches rank by matched-term count,
then evidence-item count, then edge id, and are capped at `max_relations`
(10). A matched relation's `items` are unioned into the lane's candidates;
each such item carries `via_relations`/`relation_count`, and the lane ranks
by `seed_count + relation_count` first, which reduces to spec-26's order when
`relation_targets` is off. Every drop is counted in
`LaneStats::relations` (`RelationMatchStats`): common terms ignored,
matches capped, zero-evidence relations skipped, and — counted by
`AgentMemory::graph_lane_retrieve_with` — relations none of whose items still
resolve in the store. `strength` is deliberately never read: it is a max-kept
LLM extraction value saturated at 0.8–0.9, not a confidence. The served
default `DEFAULT_RELATION_TARGETS` is `false` until spec-27's R10 frozen rule
(`specs/checks/27r-default-relations.py`) promotes it after a measured G5.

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
