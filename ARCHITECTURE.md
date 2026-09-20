# Agent Memory Service — Architecture

Companion to [`PLAN.md`](./PLAN.md) (staged implementation spec) and
[`CLAUDE.md`](./CLAUDE.md) (agent instructions / hard constraints). This
document is the detailed component and data-flow reference — read `PLAN.md`
first for the "what and why", this file for the "how it fits together".

## 1. Crate / process topology

> **UPDATED 2026-09-20 (spec-01 Phase 2).** This section previously described
> **two deployable binaries on two ports**. That is no longer the topology: the
> MCP surface is now mounted onto the REST server's router and served by **one
> process on one port over one store**. The old arrangement is preserved below
> only as history, because the reason it was wrong is instructive — see
> `docs/ops/SINGLE-PROCESS-TOPOLOGY.md`.

Three crates, one standalone Cargo workspace, **one deployable binary**.

```mermaid
graph TB
    subgraph "agent-memory (standalone Cargo workspace)"
        CORE["agent-memory-core<br/>(library)"]
        SRV["agent-memory-server<br/>(bin `amem`, axum + rmcp)"]
        MCP["agent-memory-mcp<br/>(library only — no bin)"]
        SRV -->|depends on| CORE
        MCP -->|depends on| CORE
        SRV -->|mounts its router| MCP
    end

    CLIENT_HTTP["curl / other Rust services<br/>(reqwest, or agent-memory-core's<br/>client.rs feature)"]
    CLIENT_MCP["LLM agents<br/>(MCP clients)"]

    CLIENT_HTTP -->|"HTTP :7420 /v1/*"| SRV
    CLIENT_MCP -->|"MCP Streamable HTTP :7420/mcp"| SRV

    subgraph "Shared on-disk state (ONE data dir)"
        REDB[("redb database<br/>ITEMS/VECTORS/ARCHIVE/*_INDEX/META")]
        TANTIVY[("tantivy index<br/>BM25 full-text")]
        GRAPH[("concept-graph.json<br/>petgraph co-occurrence graph")]
    end

    CORE --> REDB
    CORE --> TANTIVY
    CORE --> GRAPH
```

`agent-memory-mcp` is a **library** exposing `build_router(memory, bearer_token)`
— the single construction seam for the MCP tool surface. `agent-memory-server`
merges that router into its own over the **same** `Arc<dyn MemoryService>`, so:

- both surfaces share exactly one store, and **no configuration can point them at
  different ones** (the former env-var-selected proxy/local mode fork was deleted
  along with the standalone binary);
- the `:7421` port no longer exists.

**The old topology and why it failed.** Two processes, two ports, and an
environment variable choosing the MCP server's backing store:
`AGENT_MEMORY_REST_URL` set meant "forward calls to REST"; unset meant "open my
own `redb`". The deployed unit did not set it, so the MCP service ran against a
**private, empty** store — an MCP client read zero of the real knowledge and its
writes were invisible to every other consumer. Running both against the same
`data/` directory was never actually supported either: `redb` takes an exclusive
lock, so the second process fails to open it. Two stores was therefore the *only*
possible outcome of that design, not a misconfiguration of it.


## 2. `agent-memory-core` internal module graph

```mermaid
graph LR
    MEM["memory.rs<br/>AgentMemory facade"]

    MEM --> STORE["store/redb_store.rs<br/>RedbStore"]
    MEM --> VEC["vector/backend.rs<br/>dyn VectorBackend"]
    MEM --> FT["fulltext.rs<br/>FulltextIndex (tantivy)"]
    MEM --> GRAPH["graph.rs<br/>ConceptGraph (petgraph)"]
    MEM --> EMB["embedder.rs<br/>dyn Embedder"]
    MEM --> SEARCH["search.rs<br/>RRF fusion + decay"]
    MEM --> CONS["consolidate.rs<br/>consolidate()"]

    STORE --> SCHEMA["store/schema.rs<br/>redb TableDefinitions"]
    VEC --> HNSW["vector/hnsw_backend.rs<br/>HnswBackend (default)"]
    VEC --> QDRANT["vector/qdrant_backend.rs<br/>QdrantBackend (feature=qdrant)"]
    HNSW --> QUANT["quantize.rs<br/>QuantizationCodebook (int8)"]
    CONS --> CONFLICT["conflict.rs<br/>ConflictDetector"]
    CONS --> STORE
    CONS --> VEC

    SEARCH -.->|"reads results from"| FT
    SEARCH -.->|"reads results from"| VEC
    SEARCH -.->|"expands query via"| GRAPH

    CLIENT["client.rs<br/>AgentMemoryClient (feature=client)"] -.->|"talks to REST API,<br/>bypasses AgentMemory entirely"| SRV_EXT["agent-memory-server<br/>(remote process)"]

    style CLIENT stroke-dasharray: 5 5
    style SRV_EXT stroke-dasharray: 5 5
```

`memory.rs` is the only module allowed to hold concrete types for `store`,
`fulltext`, and `graph`. `vector` and `embedder` are held as trait objects
(`Box<dyn VectorBackend>`, `Box<dyn Embedder>`) — this is deliberate: these
are the two seams designed for swapping implementations without touching
call sites (embedded HNSW ↔ remote Qdrant; `MockEmbedder` in tests ↔
`FastEmbedEmbedder` in production).

## 3. Qdrant-ready backend seam

```mermaid
classDiagram
    class VectorBackend {
        <<trait>>
        +insert(key, embedding) Result~()~
        +remove(key) Result~()~
        +search(query, k) Result~Vec~(String,f32)~~~
        +rebuild(items) Result~()~
        +len() usize
    }
    class HnswBackend {
        -hnsw_rs index
        -QuantizationCodebook codebook
        +new(expected_capacity) Self
    }
    class QdrantBackend {
        -qdrant_client Qdrant
        -collection String
        +connect(url, collection, api_key, dim) Result~Self~
    }
    VectorBackend <|.. HnswBackend
    VectorBackend <|.. QdrantBackend

    note for QdrantBackend "compiled only with\ncargo feature = qdrant"
```

Selection happens exactly once, in `AgentMemory::new`, by matching on
`MemoryConfig.vector_backend: VectorBackendKind`:

```mermaid
flowchart LR
    CFG["MemoryConfig.vector_backend"] -->|Hnsw| A["Box::new(HnswBackend::new(..))"]
    CFG -->|"Qdrant{url,collection,api_key}<br/>(feature=qdrant)"| B["Box::new(QdrantBackend::connect(..).await?)"]
    A --> DYN["Box&lt;dyn VectorBackend&gt;<br/>stored in AgentMemory"]
    B --> DYN
```

Every downstream consumer (`search.rs`, `consolidate.rs`, REST/MCP handlers)
only ever calls trait methods on `DYN`. This is what makes "point this
deployment at a Qdrant cluster instead of the embedded index" a **config
file change** (`vector_backend = "qdrant"` + connection details), not a code
change or redeploy of different logic.

## 4. Write path — `store_insight` (optimized 2026-07-11)

Mutating calls follow a two-phase design:

1. **Atomic storage** (one `redb::WriteTransaction`): `ITEMS` + `VECTORS` (if HNSW path)
   + all index tables, so indices never drift relative to `ITEMS`.

2. **Asynchronous indexing** (background tasks): tantivy fulltext index commits,
   concept graph saves, and vector rebuilds happen outside the transaction,
   batched for throughput. A background task commits at either `>= 64 pending docs`
   or `500 ms` elapsed, whichever is sooner. Callers requiring read-after-write
   visibility can call `AgentMemory::flush()` to wait for the next commit
   (rare use case).

```mermaid
sequenceDiagram
    participant Caller
    participant AgentMemory as memory.rs
    participant Embedder as embedder.rs
    participant Vector as dyn VectorBackend
    participant Fulltext as fulltext.rs
    participant Graph as graph.rs
    participant Store as store/redb_store.rs (redb WriteTransaction)

    Caller->>AgentMemory: store_insight(key, content, metadata)
    AgentMemory->>Embedder: embed(content)
    Embedder-->>AgentMemory: Vec<f32>
    AgentMemory->>Store: store_item(item)  Note over Store: ITEMS + TOPIC_INDEX/<br/>GLOBAL_KEYS/SHARED_INDEX/<br/>TAG_INDEX + VECTORS (HNSW only)<br/>updated atomically in one Txn
    Store-->>AgentMemory: Ok
    Note over AgentMemory: returns immediately;<br/>background commit task<br/>handles vector/fulltext/graph<br/>async (batched every 500ms or >=64 docs)
    AgentMemory-->>Caller: Ok(())
```

Note the explicit eventual-consistency seam: the `redb::WriteTransaction`
atomically covers `ITEMS` + index tables (and, on the `HnswBackend` path,
`VECTORS`/`PENDING_VECTORS`). The vector insert, fulltext index, and graph
index calls happen **after** that transaction commits and are each
independently fallible — `memory.rs`'s doc comments must specify the
retry/logging behavior when one of these three post-commit steps fails
(the item is durably stored regardless; it just may be temporarily
under-indexed for search until retried or fixed by `consolidate()`'s
`rebuild`/`recalibrate_quantizer` paths).

## 5. Read path — `retrieve_semantic` (hybrid RRF, parallelized 2026-07-11)

```mermaid
sequenceDiagram
    participant Caller
    participant AgentMemory as memory.rs
    participant Graph as graph.rs
    participant Embedder as embedder.rs
    participant Vector as dyn VectorBackend
    participant Fulltext as fulltext.rs
    participant Fusion as search.rs

    Caller->>AgentMemory: retrieve_semantic(topic, query, k)
    AgentMemory->>Graph: expand_query(tokenize(query), hop=1, limit)
    Graph-->>AgentMemory: expanded terms
    par BM25 lane (tantivy cached IndexReader)
        AgentMemory->>Fulltext: search(query, k*over_fetch)
        Fulltext-->>AgentMemory: Vec<(key, bm25_score)>
    and Vector lane (HNSW or Qdrant)
        AgentMemory->>Embedder: embed(query)
        Embedder-->>AgentMemory: Vec<f32>
        AgentMemory->>Vector: search(embedding, k*over_fetch)
        Vector-->>AgentMemory: Vec<(key, cosine_score)>
    and Graph-expanded vector lane
        AgentMemory->>Embedder: embed(query + " " + expanded terms)
        Embedder-->>AgentMemory: Vec<f32>
        AgentMemory->>Vector: search(embedding, k*over_fetch)
        Vector-->>AgentMemory: Vec<(key, cosine_score)>
    end
    Note over AgentMemory: all three lanes run in parallel via tokio::join!
    AgentMemory->>Fusion: reciprocal_rank_fusion([bm25, vector, graph_vector], k=60.0)
    Fusion-->>AgentMemory: Vec<(key, rrf_score)> with deterministic tie-break
    AgentMemory->>Fusion: temporal_decay_multiplier(item.timestamp, half_life_days) per item
    Fusion-->>AgentMemory: final ranked Vec<(MemoryItem, f64)>
    AgentMemory-->>Caller: top k
```

This is the GraphRAG-style hybrid pattern: three ranked lanes (lexical, semantic,
semantic-with-graph-expansion) fused with Reciprocal Rank Fusion (k=60, deterministic
tie-break on `(topic, key)` for reproducibility), then re-weighted by a temporal
decay multiplier so recent/important memories outrank stale ones at equal relevance.

**Optimization (2026-07-11)**: all three lanes now execute in parallel via
`tokio::join!`, reducing total latency by up to 3x on multi-core systems.
HNSW `ef_search` is adaptive: `max(64, over_fetch * 2)` to balance recall/latency.

## 6. `consolidate()` lifecycle (optimized 2026-07-11)

```mermaid
stateDiagram-v2
    [*] --> LoadCorpus: consolidate(opts) called
    LoadCorpus --> PrecomputeConcepts: one-pass corpus load,<br/>precompute concepts & embeddings (O(n) not O(n²))
    PrecomputeConcepts --> DetectDuplicates: for every live item
    DetectDuplicates --> MergeDuplicates: cosine_sim >= merge_similarity_threshold
    MergeDuplicates --> DetectConflicts
    DetectConflicts --> ApplyDecay: ConflictDetector.scan()
    ApplyDecay --> ArchiveLowImportance: importance *= temporal_decay_multiplier(..)
    ArchiveLowImportance --> HardDeleteExpiredArchive: importance < decay_floor -> archive (never direct delete)
    HardDeleteExpiredArchive --> RebuildIfNeeded: > 20% tombstones -> rebuild HNSW
    RebuildIfNeeded --> RecalibrateQuantizer: if opts.recalibrate_quantizer (HnswBackend only)
    RecalibrateQuantizer --> [*]

    note right of ArchiveLowImportance
        Never hard-deletes directly.
        Archive-before-hard-delete is
        the only deletion path.
    end note

    note right of RebuildIfNeeded
        Soft-deletes (tombstones) trigger
        HNSW rebuild for < 20% deleted.
        Hard deletions only after grace period.
    end note
```

Returns a `ConsolidationReport { duplicates_merged, conflicts_detected,
memories_archived, memories_hard_deleted, quantizer_recalibrated }`.

**Optimization (2026-07-11)**: loads corpus once (was 3–4 full rescans),
precomputes all concepts and embeddings upfront (O(n) not O(n²)), uses batch
reads (`get_items_batch`) to reduce redb transaction overhead. Consolidation
now O(n log n) instead of O(n²).

## 7. redb schema (entity relationship view)

```mermaid
erDiagram
    ITEMS ||--o| VECTORS : "quantized embedding (HnswBackend only)"
    ITEMS ||--o| PENDING_VECTORS : "raw embedding, pre-calibration"
    ITEMS ||--o{ TOPIC_INDEX : "topic scope"
    ITEMS ||--o{ GLOBAL_KEYS : "global scope"
    ITEMS ||--o{ SHARED_INDEX : "shared scope (per related topic)"
    ITEMS ||--o{ TAG_INDEX : "one row per tag"
    ITEMS ||--o| ARCHIVE : "soft-deleted, grace period"
    META ||--|| ITEMS : "schema_version, quant codebook (crate-wide, not per-item)"

    ITEMS {
        string key PK
        bytes bincode_MemoryItem
    }
    VECTORS {
        string key PK
        bytes int8_quantized_vector
    }
    ARCHIVE {
        string key PK
        bytes item_plus_archived_at
    }
    TOPIC_INDEX {
        string topic PK
        string item_key
    }
    TAG_INDEX {
        string tag PK
        string item_key
    }
```

## 8. Deployment topology (lnx)

> **UPDATED 2026-09-20.** This section previously described **two podman
> containers on ports 7420 and 7421, sharing a bind-mounted `./data`**. That is
> no longer the deployment, and the "shared data volume" claim was never
> achievable anyway — see below. History: `docs/ops/RETIRED-two-process-topology.md`.

```mermaid
graph TB
    subgraph DEV["dev container (build host)"]
        DEVCODE["agent-memory source"]
        BUILD["cargo build --release -> `amem`"]
        DEVCODE --> BUILD
    end

    BUILD -->|"copy the binary"| LNX

    subgraph LNX["lnx (native, no container)"]
        UNIT["systemd user unit<br/>amem.service<br/>(enable + Linger=yes)"]
        PROC["ONE process `amem`<br/>:7420"]
        UNIT --> PROC
        DATA[("~/.local/share/amem/data/rest<br/>(the ONE store)")]
        PROC --> DATA
    end

    CLIENT["curl / MCP clients<br/>(pi, Hermes hooks, Claude)"] -->|"tailnet :7420<br/>/v1/* and /mcp"| PROC
```

Notes:

- **Build in the dev container, run natively on lnx.** The build host supplies
  the Rust toolchain; lnx has none. The binary needs at most `GLIBC_2.34` and
  lnx provides 2.42.
- **Install**: `deploy/install.sh` (see `docs/ops/USING-AMEM.md`).
- **One process, one port, one store.** `/v1/*` and `/mcp` are served by the same
  listener over the same `Arc<dyn MemoryService>`. `:7421` no longer exists.
- **The containers are retired** (definitions moved to
  `~/.config/containers/systemd.retired/`, never deleted).
- **The old "shared `./data` bind mount" was fiction.** Two processes cannot
  share a `redb` store: it takes an exclusive lock, so the second open fails.
  Two separate stores was the only reachable outcome of that topology — which is
  exactly the defect Phase 2 removed. The lesson is in
  `RETIRED-two-process-topology.md` §Lessons.


## 9. Why these seams, specifically

| Seam | Why a trait/boundary here and not elsewhere |
|---|---|
| `VectorBackend` | Only component with a plausible future "outgrow embedded, move to a service" story (Qdrant). Everything else (redb, tantivy, petgraph) has no remote-service equivalent worth abstracting for. |
| `Embedder` | Tests must never require a network call or ONNX model download; `MockEmbedder` makes that free. Production wants real embeddings; feature-gating `FastEmbedEmbedder` keeps the mandatory dependency surface small. |
| `agent-memory-server` / `agent-memory-mcp` **as crates** (not processes) | Two very different consumer shapes (human/curl vs LLM tool-calling) with different concerns (REST route additions vs MCP tool descriptions). Keeping them as separate *crates* means a REST change does not have to reason about MCP tool schemas. **Updated 2026-09-20:** that separation is now a *source* boundary only — the MCP router is mounted into the server's router and served by one process over one store (Phase 2). The earlier reading of this row justified two *processes*, which produced the two-store defect; see `docs/ops/RETIRED-two-process-topology.md`. |
| Archive-before-hard-delete | Consolidation is inherently a lossy, heuristic process (similarity thresholds, decay curves). A grace period makes bad consolidation decisions recoverable instead of catastrophic. |
