# amem performance analysis — is a new engine the way?

> **Status: reference (dated record).** Kept for provenance; it describes the state at its own date, not the current system — see `docs/INDEX.md` for the catalogue and `HANDOFF.md` for current state.

**Date**: 2026-12-15. **Source of the question**: the operator pasted an option list (replace/evolve the redb
layer with CozoDB, SurrealDB, Grafeo; or add usearch/hnsw_rs, a CSR adjacency, fjall) and asked whether any of
it makes amem perform better. This document answers with measurements of the live service and of a copy of the
live store, not with an opinion about engines.

## 1. Where amem stands after 2026-12-15 (release build, snapshot in memory)

Store: 42 896 live items, 8 627 entity-graph entities, 14 335 relations, 39 964 vectors.

Live HTTP, median of 5 — **after** the NEED-011 work of the same evening (`0.1.0+ad28a6a`, 22:28Z):
graph-context **7.0 ms**, graph-lane **34.4 ms**, search **5.7 ms**, node **1.9 ms**, topics **9.2 ms**
(start of the evening, debug build, no snapshot: graph-context 892 ms, graph-lane 758 ms, node 216 ms).

Before the NEED-011 change, on build `0.1.0+fbb571f` (release + snapshot only):

| route | ms |
|---|---|
| `GET /v1/graph/node/redb` | 2.4 |
| `GET /v1/graph/topics` | 7.8 |
| `GET /v1/health` | 0.5 |
| `GET /v1/memory/workspace/search?q=…` (BM25 + HNSW) | 5.1–14.6 |
| `GET /v1/memory/workspace/graph-context?q=…` | 71.8 |
| `GET /v1/memory/workspace/graph-lane?q=…` | 89.6 |

Same store copied to disk, stage timings in release (`entity_snapshot_bench`):

| stage | ms |
|---|---|
| `dump_entity_graph` (the old per-request cost) | 19.5–60.7 |
| snapshot build at boot (once) | 4.3–21.4 |
| `scope_graph(corpus, topic=workspace)` | 4.1 |
| `context_for_query` (the graph-context scoring) | 30.3 |
| `graph_lane_run` (the graph-lane matching) | 55.8 |
| `node_view` on the snapshot | 0.21 |
| `shortest_path` on the snapshot | 0.67 |

Boot of the release service (journal, 22:03:12–18Z): vectors read + snapshot 23 ms, HNSW codebook 95 ms,
39 964 vectors inserted in **5.15 s**, listener up at 0.0 s (serves while building).

**Reading of the numbers.** Storage is not the bottleneck. A one-hop node query is 0.2 ms, a shortest path
0.7 ms, the whole topic scope 4 ms — all served from ordinary `Vec`s in RAM. What is left of the 72/90 ms is
**CPU scoring in application code**: `context_for_query` and `graph_lane_run` scan every entity (8 627) and
relation (14 335) and score lexical overlap per request; `graph_lane` then hydrates up to 305 items from redb.
The debug binary that was deployed until today (now fixed: release) made all of it ~12× slower.

## 2. The options in the pasted note, judged against these numbers

### 2.1 Replace the engine: CozoDB, SurrealDB, Grafeo

What they genuinely offer: Datalog/query-language graph traversals, native HNSW and FTS in one engine,
declarative path queries, MVCC.

Why it does NOT pay for amem today:

- **Traversal is not the cost.** `node_view` 0.2 ms and `shortest_path` 0.67 ms come from a cached in-memory
  graph; an engine cannot improve on microseconds, and a Datalog query would add its own translation cost.
- **The 30–56 ms is scoring, not storage.** `context_for_query` / `graph_lane_run` are lexical relevance
  functions over entity text — they would be re-written against the new engine, not removed by it.
- **The price is a full migration**: 42.9 k items, 40 k vectors, the ledger, the topic/tag indexes, 100+ tests,
  the gate, the deploy, the offline CLI; redb is one file the whole service already shares safely.
- **Operational fit**: amem is one Rust binary with redb + tantivy + in-memory HNSW; Cozo/Surreal/Grafeo are
  young or heavy (Surreal is a server-grade engine; Grafeo is new). `redb` already does what amem asks.

**Verdict**: no. Revisit only if the graph reaches ~10× today's size (≈100 k entities / 150 k relations) or if
declarative multi-hop queries become a product requirement. Until then the engine is not what is slow.

### 2.2 usearch / hnsw_rs (vector ANN)

amem **already runs an in-memory HNSW** (`crates/core/src/vector/hnsw_backend.rs`): 39 964 vectors, search in
the 5–15 ms range together with BM25 and item hydration; boot rebuild in 5.15 s in release. usearch would add
SIMD + mmap, which matters when the vector set no longer fits comfortably in RAM (10× larger) or when the boot
rebuild becomes seconds that matter (it is 5 s today; `NEED-004` persists the index to make it ~0).

**Verdict**: not now. Possible swap of the ANN crate if the vector count grows 10×; measure first.

### 2.3 CSR adjacency / mmap for graph traversal

The snapshot already keeps entities and relations in contiguous `Vec`s. What is linear today is not traversal
but *matching*: `context_for_query` and `graph_lane_run` scan all relations to find those touching a matched
entity. A per-name adjacency `HashMap<String, Vec<usize>>` in the snapshot (same shape as the existing
`by_name`/`by_item` maps) turns "edges of X" into O(deg) and lets the two scorers stop scanning all edges —
cheap, contained in `entity_snapshot.rs`, no engine change. **NEED-011** in the queue.

**Verdict**: adopt the adjacency map when the scoring path is reworked (it is part of the fix for 2.4).

### 2.4 fjall (LSM) instead of redb

redb is a copy-on-write B-tree; the write path amem uses is small per call (item upsert, ledger row). No write
latency measurement exists yet; the pasted note assumes ingestion pressure that amem does not have. Before
considering a storage swap: measure the hook's ledger write and the upsert path.

**Verdict**: no evidence for it; not now.

## 3. What WOULD make amem faster (ranked, with the expected win)

| # | change | target | expected |
|---|---|---|---|
| 1 | **Precomputed token sets per corpus entity in the snapshot** (NEED-011, done 2026-12-15): `context_for_query_indexed` / `graph_lane_run_indexed` match against token sets instead of re-normalising and re-splitting every entity per request; the default scope (All) no longer clones the whole graph to reorder it (ad28a6a) | `context_for_query` 29.0 → **1.7 ms**; `graph_lane_run` 49.8 → **21.5 ms**; live graph-context 53.6 → **7.0 ms** | done — boot build 4.3 → 68.8 ms once |
| 2 | **Adjacency map in the snapshot** (`name -> edge indices`) so `graph_lane_after_ctx` stops rebuilding a `BTreeMap<String, BTreeMap<String, usize>>` from 14 335 relations per request (the remaining 21.5 ms) | graph_lane_run 21.5 ms | expected single-digit ms — **open (NEED-012)** |
| 3 | **Hydration of graph-lane candidates**: measure the 305 item lookups in redb separately | unknown (part of the 90 ms) | maybe 5–20 ms; batch read if it dominates |
| 4 | **HNSW persistence** (NEED-004) | 5.15 s at every restart | ~0 |
| 5 | **Measure the write path** (hook ledger row, `/v1/memory/…/insights`) before considering fjall | unknown | decides 2.4 |

Already done today and worth keeping in the baseline: release deploy (504.9 ms → 39.8 ms on graph-context in
the bench, 892 → 72 ms live), entity-graph snapshot in memory, code-index ingest through HTTP instead of a
second process.

## 4. One-line answer

amem is not slow because of redb; it is slow in two lexical scoring loops that scan every entity and relation
per request. Replace those with an inverted term index + adjacency map built once at boot (day of work), keep
redb/tantivy/HNSW, and revisit an engine swap only at 10× the current graph size.
