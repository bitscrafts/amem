# Agent Memory Service — Architecture

> **Current as of 2026-12-16 (`14bbb99`).** Diagrams in sections 1–7 predate the
> code-index (`crates/codeidx`), the entity/code graph tables, the `xtask` gate and the
> 450-line folder-module layout; for the current architecture summary see `README.md`,
> for the gate `docs/ops/XTASK-AND-GATE.md`, for readiness
> `docs/ops/PRODUCTION-READINESS-2026-12-16.md`, and for the full catalogue
> `docs/INDEX.md`. Section 12 lists older docs; `docs/INDEX.md` is the exhaustive index.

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
        the INTENDED deletion path.
        A second one exists — see §11.
    end note

    note right of RebuildIfNeeded
        Soft-deletes (tombstones) trigger
        HNSW rebuild for < 20% deleted.
        Hard deletions only after grace period.
    end note
```

Returns a `ConsolidationReport { duplicates_merged, conflicts_detected,
memories_archived, memories_hard_deleted, quantizer_recalibrated, ... }` — the
full set of counters is large and deliberately so; every one exists because its
absence once made a silent failure indistinguishable from a quiet night.

**Step 4 (grace-period eviction) has never fired in production.** The MCP/REST
default for `archive_grace_days` is **14 days** (`consolidate.rs:150`) while the
cron sets **365**; the store was born 2026-08-xx, so nothing has crossed either
threshold. `memories_hard_deleted` is `0` across every logged night. This matters
because it means the eviction path is **unexercised in production**, and the
archive it would consume holds 925 rows (measured 2026-09-24 — see §11).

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

## 8. Deployment topology (host)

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

    BUILD -->|"copy the binary"| HOST

    subgraph HOST["host (native, no container)"]
        UNIT["systemd user unit<br/>amem.service<br/>(enable + Linger=yes)"]
        PROC["ONE process `amem`<br/>:7420"]
        UNIT --> PROC
        DATA[("~/.local/share/amem/data/rest<br/>(the ONE store)")]
        PROC --> DATA
    end

    CLIENT["curl / MCP clients<br/>(pi, Hermes hooks, Claude)"] -->|"tailnet :7420<br/>/v1/* and /mcp"| PROC
```

Notes:

- **Build in the dev container, run natively on host.** The build host supplies
  the Rust toolchain; host has none. The binary needs at most `GLIBC_2.34` and
  host provides 2.42.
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
| Archive-before-hard-delete | Consolidation is inherently a lossy, heuristic process (similarity thresholds, decay curves). A grace period makes bad consolidation decisions recoverable instead of catastrophic. **Caveat:** the grace period only helps if something can actually read the archive — see §11. |

## 10. Observability — the metrics series

> **ADDED 2026-09-24.** Full detail: [`docs/ops/OBSERVABILITY.md`](docs/ops/OBSERVABILITY.md).

Every instrument before this was a **snapshot** or a **short rotating log**: the
health watcher's baseline is overwritten nightly (sees yesterday, never a trend)
and `consolidation.log` keeps `KEEP=4`. Nothing could answer *"how has this
behaved over the last N days?"* — and that question is **unanswerable
retroactively**, because the data must be kept as it is produced.

```mermaid
graph LR
    subgraph "sources (already existed)"
        G["no-loss-gate-summary.log"]
        C["consolidation.log (JSON)"]
        S["consolidation-summary.log (k=v)"]
        H["consolidate-health-baseline.env"]
    end
    subgraph "series"
        A["amem metrics --append<br/>one JSONL row per run"]
        M[("metrics.jsonl<br/>append-only, never rotated")]
        B["amem metrics --backfill<br/>recover what rotation discarded"]
    end
    R["amem metrics --report<br/>first→last · slope/day · TREND vs NOISE"]
    T["amem-metrics-append.timer<br/>08:05 UTC"]

    G --> A
    C --> A
    S --> A
    H --> A
    A --> M
    B --> M
    M --> R
    T -.->|runs| A
```

Design rules that matter more than the statistics — a metrics tool that lies is
worse than none, because it converts missing knowledge into false confidence:

| rule | why |
|---|---|
| **Absent is not zero** — an unreadable counter is JSON `null` | otherwise a broken reader looks like a quiet night (register C37) |
| **Backfilled rows are labelled** (`backfill: true`, `source`) | reconstructed history is weaker evidence than observed history |
| **A slope is a trend only when it beats the series spread** | otherwise the verdict is `flat/noisy`; the tool does not invent a direction |
| **No extrapolation below 4 samples** | time-to-threshold prints its `n` and is labelled a prompt to look, never a forecast |
| **Unparseable rows are surfaced** | silently skipping one would understate the series |

The append never fails its caller: a metrics write that could break the nightly
job would be worse than no metrics at all.

### Scheduling is part of observability (register C49b)

The jobs were scheduled by cron under a `CRON_TZ=UTC` line, and **this host's
cron (`3.0pl1-197`, Debian/Vixie) does not implement `CRON_TZ`** — it ignored it
silently, so every job ran one hour early in local time. `0 5` local = **04:00
UTC = the exact edge of the deepseek free-tier peak** the schedule existed to
avoid.

They are now **systemd user timers**, for one reason: **checkability**.
`systemd-analyze calendar` prints the next elapse in both local and UTC, so a
schedule is verified *without waiting for it*. Shifting the hour fields to local
equivalents would only relocate the bug to each DST switch.

```
deploy/systemd/user/amem-job@.service       one template, %i = script basename
deploy/systemd/user/amem-*.timer            OnCalendar=*-*-* HH:MM:SS UTC
```

| job | UTC | job | UTC |
|---|---|---|---|
| consolidation | 05:00 | health watcher | 07:00 |
| backup | 05:30 | metrics append | 08:05 |
| no-loss gate | 05:45 | | |

Installed to `~/.local/share/systemd/user/` (**not** `.config/systemd/user`) to
match the precedence note in `amem.service`: the `~/.local` path sits below the
quadlet generator, so these do not shadow the container's unit.

## 11. The archive, and the second deletion path

> **ADDED 2026-09-24.** Registers C75, C77, C78. Spec: `specs/08-condense-before-evict.md`.

The archive is **larger and less reachable than its design implies**.

**Measured 2026-09-24, read-only, on a copy of the live store:**

```
archive_rows        925      (cumulative; a night's delta is ~30–250)
live_and_archived    56      keys present in BOTH ITEMS and ARCHIVE
oldest_archived_at   2026-09-16
newest_archived_at   2026-09-24
days_with_archive     9
```

The census is produced by `crates/core/examples/archive_census.rs`
(`RedbStore::archive_census()`). Before it existed these numbers were
**unobtainable** — `ArchiveEnvelope` is private and nothing surfaced its
timestamp — so any statement about the archive's size was an unmeasured claim.

Three consequences, in order of severity:

1. **`ARCHIVE` is not readable by retrieval.** `ArchiveEnvelope` keeps the whole
   item, but `retrieve_semantic` resolves its fused keys through
   `get_items_batch` over the **live** `ITEMS` table, so an archived item returns
   `None` and is dropped. Archived knowledge is present and **unusable**: "the
   archive is a safety net" is true of the bytes and false of every code path.
2. **A second, silent deletion path exists** (register C77). `archive_item`
   writes `ARCHIVE[key]` with **`insert`** (`redb_store.rs:373`), so a key that is
   archived, restored live, and archived again **replaces** its first envelope.
   No counter, no log line, no Step 4. The 56 `live_and_archived` keys are the
   precondition for exactly this; the count is a **lower bound on exposure**, not
   proof that a body was lost, because a key can legitimately be in both tables
   mid-restore.
3. **The fulltext index is never cleaned on removal** (register C75). Nothing
   calls `FulltextIndex::remove_item` from a production path — `archive_item` and
   `hard_delete_item` both omit it. Measured as **latent, not live**: stale
   entries cannot produce a wrong answer (consequence 1's `get_items_batch` drops
   them) and no crowding was observable across six diverse queries. It becomes
   live only if something consumes fulltext keys *without* resolving them
   against `ITEMS` — which is exactly what an eviction sweep would do.

**The no-loss gate cannot certify any of this** (register C78). Its population is
`ITEMS`; archived items are never probed. A sweep that destroyed every archived
body would leave the gate's rate **unchanged**. Any before/after claim about
eviction must use a population that **includes** the swept items.

**Why nothing sweeps today.** `archive_grace_days` defaults to **14** in the
library and MCP/REST, and the cron overrides it to **365**; the store is younger
than either, so `memories_hard_deleted` is `0` on every logged night. The
eviction path — the only hard delete in the system — is therefore
**unexercised in production**, and the ordering trap it carries (a tantivy commit
and a redb transaction cannot be made atomic, so a crash between them leaves
either a dangling index entry or, worse, a live item with no index entry) has
never been forced.

## 11b. The second deletion path, and how it is counted

§11 named the overwrite: `archive_item` writes `ARCHIVE[key]` with an **insert**,
so `archive -> restore -> archive` for one key replaces the earlier archived body.
Nothing moved a counter and nothing was logged. That is now instrumented — the loss
is **counted, not stopped** (`028bc2a`):

```
archive_item         reads ARCHIVE before it writes. On collision: tracing::warn!
                     naming the key + archive_overwrite_count.fetch_add(1)
                     (Arc<AtomicUsize> on RedbStore, production not cfg(test))
counter surfaces     RedbStore -> ConsolidationReport::archive_overwrites (delta
                     per run) -> ConsolidationReportDto -> the cron summary line
retroactive          ArchiveCensus::overwrite_suspects — keys in BOTH ITEMS and
                     ARCHIVE whose archived timestamp EQUALS the live item's
```

**Why the write was not changed.** Whether `archive_item` should refuse the
overwrite, or `ARCHIVE` should become append-only keyed by `(key, archived_at)`,
changes the on-disk schema and the recovery story. That is a human decision, and
it is the point of this commit that it can now be made on a number.

**The honesty boundary on `overwrite_suspects`.** It is named a SUSPECT because
the signature it detects — archived body identical to the live body — is consistent
with the overwrite having happened AND with a restore having re-written identical
content. It is a lower bound on suspicion, never a loss count, and the doc comment
carries both readings. An instrument that overstates is worse than one that says less.

**Measured on a size-verified copy** (`17,379,328` B, `fulltext/` included):

| metric | value | meaning |
|---|---|---|
| `archive_rows` | 956 | total rows in ARCHIVE |
| `live_and_archived` | 56 | in BOTH tables — the precondition, a lower bound |
| `overwrite_suspects` | 42 | archived body IS the live body — the overwrite signature |

**A counter that is always zero proves nothing.** The detection was falsified by
neutralising it (`if archive_table.get(key)?.is_some()` → `if false`), which made
`test_archive_overwrite_is_counted_and_replaces_prior_body` fail `left: 0, right: 1`;
the mutation compiled, the file was restored byte-exact, the test passed again. The
same defect class is recorded twice in this project (C67, C76): a `== 0` assertion
passes whether the counter works or is unreachable.

**Still open.** The write itself is unchanged, so the loss can still happen — it is
now visible. `C78` remains: the no-loss gate cannot certify any of this, because its
population is `ITEMS` and archived items are never probed.

---

## 11c. Production state — what runs, and what is deliberately off

Verified 2026-09-24 against the running service, not from the repository.

| subsystem | state | evidence |
|---|---|---|
| **consolidation** | RUNNING nightly | systemd timer `05:00 UTC`; last run `2026-09-24T04:07Z`; `call_failures=0` |
| **synthesis** (spec-07) | RUNNING — proved on a copy | `clusters_found 7386` · `attempted 10` · `written 7` · `call_failures 0` · `rejected_citations 2`; the 7 written keys are in the `synthesis/` topic |
| **condense / eviction** (spec-08) | OFF BY DESIGN, code complete | `evict_archived` defaults `false`, `evict_off_by_default_even_with_zero_grace` guards it, `memories_hard_deleted = 0` on every logged night. E0–E3 evidence gathered; **enabling it in production is a human decision on the E2 loss** (up to 5949 chars discarded on one key), never an exit criterion |
| **concept graph** | MAINTAINED but **NOT READ in production** | rebuilt from 1181 items → `nodes=136820 edges=1123468`; `graph_enabled` exists and the comment is explicit: *"nothing reads the graph in production, so this removes pure cost and changes nothing"*. C48 measured the graph lane at 6.9% (misses 101→39, not decisive) and **the lane was deliberately NOT shipped** |
| **observability** | RUNNING | append-only series `~/.local/state/amem/metrics.jsonl`; timers `05:45` gate, `07:00` health, `08:05` metrics |
| **backup / restore** | 10 generations, KEEP_DAILY=7 WEEKLY=4 · **restore VERIFIED 2026-09-24** (`25/25` manifest, restored copy opens at `items=1140`, gate passes) — procedure in [`docs/ops/DISASTER-RECOVERY.md`](docs/ops/DISASTER-RECOVERY.md) |
| **archive census** | AVAILABLE on demand | `crates/core/examples/archive_census.rs` → `956 rows / 56 live_and_archived / 42 overwrite_suspects` |

**The graph deserves a plain statement, because "the graph works" and "the graph is used" are different claims.** It is built, maintained, snapshotted and correct — and no production retrieval path reads it. The only reader is `graph_lane.rs`, and the lane it feeds was measured (C48) and rejected: 6.9% of otherwise-unreachable items recovered, which does not beat the free alternative. So the graph is **cost with no measured benefit**, and `concept_graph_enabled` exists precisely to turn it off. That is a deliberate open decision, not an oversight — and it is why the answer to "is the graph working?" is "it is maintained; it is not on the retrieval path".

**A second honesty note on synthesis**, learned the hard way today: an earlier attempt to prove it on a copy reported `call_failures=77` and looked like a defect or a quota problem. It was neither — the test ran the binary WITHOUT the LLM key. With the key, loaded the same way the systemd unit does (`EnvironmentFile`), `call_failures=0` and 7 syntheses were written. **A probe that is missing its credentials reports a fault that does not exist**, which is the same class of error as the C73 probe that mutated the store it was measuring.

---

## 12. Document index (historical selection — exhaustive index: `docs/INDEX.md`)

| document | read it for |
|---|---|
| [`ARCHITECTURE.md`](ARCHITECTURE.md) | this file — components and data flow |
| [`PLAN.md`](PLAN.md) | staged implementation spec (the "what and why") |
| [`CLAUDE.md`](CLAUDE.md) | agent instructions and hard constraints |
| [`docs/ops/SINGLE-PROCESS-TOPOLOGY.md`](docs/ops/SINGLE-PROCESS-TOPOLOGY.md) | one process, one port, one store |
| [`docs/ops/RETIRED-two-process-topology.md`](docs/ops/RETIRED-two-process-topology.md) | why the two-process design failed |
| [`docs/ops/KNOWLEDGE-PRESERVATION.md`](docs/ops/KNOWLEDGE-PRESERVATION.md) | what must survive any change; the pre/post gate |
| [`docs/ops/MEASUREMENT-HARNESS.md`](docs/ops/MEASUREMENT-HARNESS.md) | the no-loss probe and the importance-shuffle control |
| [`docs/ops/OBSERVABILITY.md`](docs/ops/OBSERVABILITY.md) | the metrics series, the report, and the timer schedule |
| [`docs/ops/MEMORY-SYNTHESIS.md`](docs/ops/MEMORY-SYNTHESIS.md) | items that generalise other items (spec-07) |
| [`docs/ops/CONCEPT-GRAPH.md`](docs/ops/CONCEPT-GRAPH.md) | the concept graph, and why it earns no retrieval lane |
| [`docs/ops/USING-AMEM.md`](docs/ops/USING-AMEM.md) | operating the service |
| [`docs/ops/OLLAMA-CLOUD-COST-AND-LIMITS.md`](docs/ops/OLLAMA-CLOUD-COST-AND-LIMITS.md) | measured cost behaviour of the LLM enhancer |
| [`specs/`](specs/) | numbered specs — requirements, TDD contracts, exit criteria |
| `HANDOFF.md` | current session state and resume commands |
