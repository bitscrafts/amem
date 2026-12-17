# OPUS REVIEW — what is missing for the graph to be fully functional

> **Status: review (dated record).** Kept for provenance; it describes the state at its own date, not the current system — see `docs/INDEX.md` for the catalogue and `HANDOFF.md` for current state.

> **Provenance.** Model `claude-opus-5-5` (plan mode, read-only), dispatch 2026-12-15T21:02:13Z,
> finished 21:10:37Z. Repo `/projects/amem` @ `621d4f0` plus the uncommitted spec-33 WIP at that moment.
> Brief: `/projects/_tmp/amem-graph-review/brief-graph-functional.md`.
> Raw log: `/projects/_tmp/amem-graph-review/opus-review-20261215T210213Z.json`.
> **Nothing in this document is authorised work**: each proposal needs its own decision and its own gate.
>
> **Verified after the run** (by the orchestrator, 21:2xZ): concept graph OFF in the deployed unit and in
> the `concept-graph.conf` drop-in (the brief's premise was wrong; the reviewer was right); topics sum
> 1 184 items over 42 660 live items (2.8 %); graph-context 0.89 s, graph-lane 0.76 s, search 0.031 s,
> node 0.22 s; `ls /projects` on host → No such file or directory; HANDOFF.md:187 records the last
> extraction at coverage 1 184/1 211.


*Analysis only. Repo `/projects/amem` @ `621d4f0` plus uncommitted spec-33 WIP. Live service `http://192.0.2.10:7420`. Measured 2026-12-15.*

## Contents
- 0. Verdict in one screen
- 0.1 Premises in the brief that are wrong or incomplete
- **Part 1: Dossier**
  - 1.1 Coverage table
  - 1.2 Data model
  - 1.3 Write path
  - 1.4 Readers
  - 1.5 The code-graph WIP (spec-33)
  - 1.6 Surfaces: routes, CLI, MCP, hook
  - 1.7 Operations: deploy, gate, canary
- **Part 2: Findings and proposals** (Q1–Q7)
- **Part 3: The impact proof**
- 4. Ranked proposals, the next action, its cost and its gate

---

## 0. Verdict in one screen

amem has three graphs, and each one fails in a different way.

| graph | maintained in prod? | has a production reader? | real state |
|---|---|---|---|
| **Concept graph** (`graph.rs`, lexical co-occurrence) | **No.** The deployed unit sets `AGENT_MEMORY_CONCEPT_GRAPH=false` (measured on host; set in the unit and again in a drop-in). | No. `retrieve_related` is its only reader, and no route reaches it. | **Dead weight.** It failed three pre-registered gates (`entity_graph.rs:15-18`). Retire it. |
| **Entity graph** (`ENTITY`/`RELATION`, LLM-extracted) | **No.** It is a snapshot loaded offline by `amem entity-graph load`, and extraction exists only as an example binary. | **Yes.** It has 5 routes, 1 MCP tool and the Hermes hook. | Wired but **stale and slow**. It cites **1 184 of 42 613 live items (2.8 %)**. Each request re-reads the whole table: **0.67–0.79 s** for graph-context and **0.56–0.59 s** for graph-lane, against **0.025 s** for search. |
| **Code graph** (spec-33 WIP) | Not yet | Not yet | **Does not compile** under the default `entity-graph` feature. It wipes other repos on every index run. Its design assumes the server can read `/projects`, which **it cannot** (host has no `/projects`). |

The operator's reading is right: the connected graph is the entity graph and it has a reader; the concept graph is the disconnected one. The symptom "topics never analysed" does not contradict that reading. It comes from the other end of the same graph. The reader works, but the **writer has not run since the extraction over ~1 211 items** (`HANDOFF.md:187`, "coverage 1184/1211, 97.8 %"). The store has grown 35× since then, so new topics are by construction never analysed.

"Fully functional" therefore needs three things:
1. A reader the hook can afford: an in-memory snapshot, not a table dump on every request.
2. A writer that keeps running: incremental extraction in the idle window.
3. A code graph rebuilt on a design that matches the deployment topology: extraction on the client, ingestion on the server.

---

## 0.1 Premises in the brief that are wrong or incomplete

| # | brief claim | verdict | evidence |
|---|---|---|---|
| P1 | "the concept graph is maintained but nothing reads it" | **Wrong for production.** It is maintained only when the flag is on. The flag defaults to `true` (`core/config.rs:127`, `server/config.rs:306-310`), but the deployed unit sets it `false`. | `systemctl --user cat amem.service` on host: `Environment=AGENT_MEMORY_CONCEPT_GRAPH=false`, twice |
| P2 | `crates/server/src` only carries the flag (`config.rs:311`, `main.rs:234`) | **Confirmed.** No server or MCP source calls `retrieve_related`. | grep: no hits in `crates/server/src` or `crates/mcp/src` |
| P3 | maintained in `index_item` ~748, `remove_item` ~1145, `rebuild_from_items` at startup | **Confirmed but incomplete.** Two more maintenance sites exist: enrich (`memory.rs:1794-1799`) and consolidation (`memory.rs:1928-1934` → `consolidate.rs:1209`). | read |
| P4 | read only in `retrieve_related` (~1069) | **Confirmed for retrieval.** Consolidation also reads it, through `retire_hubs` degree checks, but only as maintenance. `core/config.rs:89` says "consolidation makes no graph calls at all", which is **false**. | `memory.rs:1931` |
| P5 | graph_lane route uses the entity graph | **Confirmed.** `memory.rs:1321` reads `let (entities, relations) = self.store.dump_entity_graph()?;` | read |
| P6 | spec-33 WIP: "not yet written: CLI verb, tests, measurement, gate, deploy" | **Incomplete.** What *is* written does not compile with `entity-graph` (F3), and `index_repo` has no caller. | §1.5 |
| P7 | gate green 20:39Z on the committed tree; binary build_time 10:26:17Z | **Both true, and together they show a gap.** The serving binary is `0.1.0+ecfaeac.dirty`. It is not HEAD `621d4f0`, and it cannot be rebuilt from any commit. The gate certified a tree, not the binary that serves. | `/v1/health` → `build.build_id` |
| P8 | ~42 500 live items | Confirmed: **42 613** | `/v1/health` |

---

# Part 1: Dossier

## 1.1 Coverage table (graph subsystem only)

LOC figures come from the inventory or from `wc -l` on today's tree.

| path | what it does (evidence) | state | findings |
|---|---|---|---|
| `core/src/graph.rs` (1739) | `ConceptGraph`: a petgraph co-occurrence graph with `index_item` :293, `remove_item` :340, `related` :395, `expand_query` :449, `rebuild_from_items` :529, `retire_hubs` :596 | **dead in prod** (flag off) | Failed G1/G2/G3 (`entity_graph.rs:15-18`). Its only retrieval reader, `retrieve_related`, is unrouted. Retire it (Q2). |
| `core/src/graph_lane.rs` (700) | Leave-one-out and masked-seed harness for the lexical lane (C48 gate). It builds its *own* `ConceptGraph` at :256 and :455. | **dead** (eval only) | Called only from `tests/integration_graph_lane.rs` and `examples/graph_*`. `summarize` has no caller. |
| `core/src/graph_lane_paired.rs` (1079) | Paired, McNemar-ready version of the same harness | **dead** (eval only) | Called only from tests and `examples/graph_paired.rs` |
| `core/src/graph_retrieval.rs` (1805) | Entity-graph RAG lane: `match_relations` :224, `graph_lane_run` :420, `rank_retrieved` :715 | **healthy, slow** | Production use via `memory.rs:1323,1369`. Each call reads a full dump (F2). WIP diff at :283 breaks `fmt`. |
| `core/src/entity_graph.rs` (454) | `EntityRecord`/`RelationRecord`, `normalise` :132, `edge_id` :118, `GraphBuilder` | **suspect** (WIP diff) | The `kind` field was inserted mid-struct, which breaks positional bincode (F13). `normalise` lowercases, which collides Rust identities (F11). The header line "nothing here is wired into a query path" is stale. |
| `core/src/entity_graph_io.rs` (424) | `build_from_cache` :68 (JSONL → graph) plus extraction helpers `pending_items` :248, `ok_keys` :230 | **healthy reader / dead writer helpers** | The extraction helpers have only example callers. That is the missing production writer (F1). |
| `core/src/entity_graph_nav.rs` (538) | `node_view` :51, `shortest_path` :115, `topics` :223, `scope_graph` :294 | **healthy** | 11/11 unit tests and 9/9 route tests (spec-31 walk). Pure functions over a dump. |
| `core/src/entity_reader.rs` (468) | `context_for_query` :151: lexical match → 1 hop → `GraphContext::render` | **healthy, slow** | Called twice per graph-context request through two dumps (F2). `entity_by_name`, `neighbours` and `degree_histogram` are examples only. |
| `core/src/code_index.rs` (392, untracked) | `index_repo` :55 does walk → hash → parse → `build_graph` :138 → `replace_code_graph` | **suspect / dead** | No caller. Defects F4–F11, F14, F16. |
| `core/src/memory.rs` (graph parts) | Concept graph boot rebuild :626-644, maintenance :747, :1138-1146, :1794-1799, :1928-1934, `retrieve_related` :1059. Entity-graph facades :1172-1370, each calling `dump_entity_graph()`. | mixed | Stale field doc at :389-391 ("snapshots it to disk after each commit"). That was false after spec-05 R6 (:843-856). |
| `core/src/consolidate.rs` :1209 | Takes `Option<&ConceptGraph>` to drop archived adjacency and retire hubs | dead in prod (`None`) | Contradicts `core/config.rs:89` |
| `core/src/config.rs` :78-110 | `concept_graph_enabled` (default `true`), with a measured cost note: +64 MB, +2 s at 1 241 items | healthy doc | The default should flip (Q2) |
| `core/src/store/schema.rs` | `ENTITY` :116, `RELATION` :121, `ENTITY_BY_ITEM` :126, `RELATION_BY_ENTITY` :132, `CODE_FILES` :138 (WIP) | healthy / WIP | `CODE_FILES` is keyed by repo-relative path **without the repo** (F5) |
| `core/src/store/redb_store.rs` (1830) | Writers: `replace_entity_graph` :1409 (full rewrite) and `replace_code_graph` :~1594 (WIP). Reader: `dump_entity_graph` :~1478 (full scan). `entity_graph_status`, `entity_graph_counts`. | **suspect** | WIP: `deserialize_relation` is a free fn inside `impl RedbStore` (block :1402-1830, fn :1513) called unqualified, so **E0425** (F3). `replace_code_graph` is not repo-scoped (F5), leaves deleted files' items (F6), and writes raw `ITEMS` (F7). |
| `server/src/routes/graph_context.rs` (141) | `GET /v1/memory/:topic/graph-context` → `entity_graph_scope_counts` :101 + `entity_graph_context` :104 | **healthy, slow** | 2 full dumps per request. **0.67–0.79 s measured.** |
| `server/src/routes/graph_lane.rs` (191) | `GET /v1/memory/:topic/graph-lane` → `graph_lane_retrieve_with` :151 | **healthy, slow** | **0.56–0.59 s measured** |
| `server/src/routes/graph_navigation.rs` (109) | `/v1/graph/node/:name`, `/v1/graph/path`, `/v1/graph/topics` | **healthy** | 0.16–0.26 s measured; 404 on an unknown node (verified) |
| `server/src/graph_cli.rs` (177) | `amem graph node\|path\|topics` (opens the store, `dump_entity_graph` :170) | **suspect** | Cannot open the live store while the service runs (OPS-011). The routes already exist, so a `--base-url` mode would fix it. |
| `server/src/entity_graph_cli.rs` (174) | `amem entity-graph load <cache.jsonl>` → `replace_entity_graph` :79. `status` :124. | healthy, but **the only writer** | Offline-only path (F1) |
| `mcp/src/tools.rs` (1386) | One graph tool, `graph_lane` :855-909 → `graph_lane_retrieve_with` | healthy | Fails open to an empty lane. No node/path/topics tools, and no code tools. |
| `codeidx/src/lib.rs` (658, untracked) | syn extractor: `walk_rust`, `parse_rust`, `module_of`, `FileFacts`. 6 unit tests on inline strings. | **unmeasured** | No real-repo test. The macro body is regex-scanned for `ident(`. |
| `xtask/src/gate.rs` (444) | Composite gate: usage-check, lint, fmt, features, test, canary | healthy | The canary step probes the *deployed* binary (OPS-012) |
| `xtask/src/canary.rs` (212) | Probes `/v1/health` :75 (`entity_graph_serving` is only a warning), graph-context :100 (red on 0 entities), `/v1/graph/topics` :140 (red on 404 or count 0) | **partial** | Does not probe graph-lane (the hook's retrieval leg) or node/path. Does not assert `build_id == HEAD && !dirty` (P7). |
| `xtask/src/test_task.rs` (296) | Runs the tests with `entity-graph`, fail-closed | healthy | |
| `xtask/src/features.rs` (172) | Checks that the default features carry `entity-graph` and that the binary contains the `graph-lane` marker :24 | healthy | |
| `xtask/src/falsify.rs` (228) | Plants defects and proves each gate goes red | healthy | |
| `xtask/src/dead_code.rs` (854) | syn call-graph dead-code finder | healthy | A third syn call graph in the workspace (Q4) |
| `xtask/src/main.rs` (253) | Dispatch | healthy | |
| `deploy/hermes/agent-memory-pre.sh` | Hook. On every `pre_llm_call` it calls search :322, graph-lane :401 and graph-context :436. | healthy, **expensive** | Measured cost per LLM call: ≈1.3 s of graph time |

## 1.2 Data model

| table | key → value | written by | read by |
|---|---|---|---|
| `ITEMS` | item key → bincode `MemoryItem` | `store_insight`/upsert (plus the WIP `replace_code_graph`, which bypasses the indices) | everything |
| `ENTITY` | `normalise(name)` → bincode `EntityRecord{name, entity_type, description, items, item_degree, relation_degree}` | `replace_entity_graph` (full rewrite) | `dump_entity_graph` (full scan) |
| `RELATION` | `edge_id = src\1tgt\1desc` (WIP: `src\1tgt\1kind\1desc`) → bincode `RelationRecord{source, target, description, [kind], strength, items}` | same | same |
| `ENTITY_BY_ITEM` | item → entity keys (multimap) | same | coverage/status |
| `RELATION_BY_ENTITY` | entity → edge ids (multimap) | same | (unused by the routes, which dump instead) |
| `CODE_FILES` (WIP) | **repo-relative path** → `CodeFileState{sha256, item_key, facts}` | `replace_code_graph` | `code_files_all` |

Two facts about the model matter most:
- **No in-memory entity graph exists.** `entity_graph_serving` means "feature compiled AND flag on" (`routes/health.rs:103`). It does not mean "a graph is loaded".
- Every reader rebuilds the graph from a full table scan **per request**.

## 1.3 Write path: who produces entities and relations today

1. `crates/core/examples/entity_extract_corpus.rs` (features `entity-graph` + `llm`) reads items, calls an LLM and writes a JSONL cache. This is an **example binary**, run by hand.
2. `amem entity-graph load <cache.jsonl>` runs `build_from_cache` (`entity_graph_io.rs:68`) and then `replace_entity_graph`, which clears and rewrites all four tables in one transaction.
3. That is the whole path. There is no REST or MCP writer, no incremental merge (DEF-005 is still open), and no job in the idle window (NEED-003 is open).

Result: the last load covered 1 184/1 211 items (`HANDOFF.md:187`). Live, `/v1/graph/topics` sums to **1 184 items under 170 topics**, against **42 613 live items**.

## 1.4 Readers

| reader | path | dumps per call | measured |
|---|---|---|---|
| graph-context | route → `entity_graph_scope_counts` + `entity_graph_context` → `context_for_query` | 2 | 0.67–0.79 s |
| graph-lane | route/MCP → `graph_lane_retrieve_with` → `graph_lane_run` + `rank_retrieved` | 1 + ranking | 0.56–0.59 s |
| node / path / topics | `entity_graph_nav::*` | 1 | 0.16–0.26 s |
| `amem graph …` CLI | `graph_cli.rs:170` | 1 | works only on a copy |
| Hermes hook | search + graph-lane + graph-context, on every LLM call | 3+ | ≈1.3 s of graph time per call |

The concept graph has no reader in production (Q1).

## 1.5 The code-graph WIP (spec-33): what is on disk

- `crates/codeidx` is a syn extractor. Its nodes are fn, struct, union, enum, variant, trait, trait method, impl, impl method, const, static, type and mod. Its edge facts are contains, case_of, calls (by final name) and imports (use-trees).
- `code_index.rs` does four things:
  - It walks the working tree and parses only files whose hash changed (`:67-92`).
  - It **re-resolves the whole repo every run** (`:94`).
  - Its call edges require the final name to be **unique across the repo** (`:142-152`, `:256-263`).
  - Its import edges use a **global** module map (`:156-160`).
- `RelationRecord.kind` (with a serde default), `edge_id` including the kind, and a legacy deserializer.
- `replace_code_graph` deletes **every** `CODE_*` entity and code-kind relation, rewrites the current repo's rows, and writes one `ITEMS` row per file (scope `Global`, `timestamp = now()`).

## 1.6 Surfaces

The routes and MCP tool are listed in §1.4.
- CLI: `amem graph node|path|topics` (read) and `amem entity-graph load|status` (write/read). Both open the store, so both fail while the service runs.
- MCP: `graph_lane` only.
- No surface exposes code, coverage, or entity/relation counts over HTTP.

## 1.7 Operations

| item | detail |
|---|---|
| Deploy | The user unit `amem.service` on host runs `~/.local/bin/amem`. Env: `AGENT_MEMORY_ENTITY_GRAPH=true`, `AGENT_MEMORY_CONCEPT_GRAPH=false`, `RAYON_NUM_THREADS=24`. RSS is **1.22 GB** (VmHWM 1.22 GB). |
| Serving build | `0.1.0+ecfaeac.dirty`, built 10:26:17Z, active since 10:27:11 GMT |
| Gate | `cargo xtask gate`: the last green run was 20:39:37Z (`_tmp/gate10-20261215.log`) |
| Canary | HTTP against the deployed service, so the gate cannot be green before a deploy (OPS-012) |
| Topology | The amem process runs on the **host host** and has **no `/projects`** (`ls` there: "No such file or directory"). The repos live in the `hermes` environment, which reaches the service over 192.0.2.10. This single fact decides where code extraction can run (F4). |

---

# Part 2: Findings and proposals

Every finding uses the format `where | what | why | severity | confidence | fix`. Findings below high confidence name the one measurement that settles them.

## Q1. What maintains the concept graph, what reads it, and what it costs

| aspect | site | detail |
|---|---|---|
| boot | `memory.rs:626-644` | If enabled: `list_all_keys` + `get_items_batch` over **all** live items + `rebuild_from_items`. If disabled: an empty `ConceptGraph::new()`. |
| per write | `memory.rs:747-749` | `index_item` inside the write closure |
| per archive | `memory.rs:1138-1146` | An extra `store.get_item` read, then `remove_item` |
| per enrich | `memory.rs:1794-1799` | `remove_item(old)` + `index_item(new)` |
| consolidation | `memory.rs:1928-1934` → `consolidate.rs:1209` | Passes `Some(graph)` to drop adjacency and `retire_hubs` |
| snapshot | `memory.rs:843-856` | Deliberately removed (spec-05 R6). `ConceptGraph::load` is reachable only from a test. |
| readers | `memory.rs:1059-1084` | `retrieve_related` → `expand_query`. It is on the `MemoryService` trait (`:121`), but **no route or MCP tool calls it**. The REST client's version (`client.rs:462-473`) forwards to plain search. The harnesses build their own instances. |

**Cost.**
- Measured 2026-09-25 on 1 241 items: **+64 MB RSS, +2 s startup** (`core/config.rs:93-97`).
- At 42 613 items: **unmeasured**. Do not extrapolate linearly; the hub retirement changes the edge growth.
- In production today the cost is **≈0**, because the flag is off.

**Settling measurement, if anyone wants it:** boot a copy of the live store with `--concept-graph true` and `false`, and read the `concept graph rebuilt` log line (`memory.rs:638-643`) plus VmHWM.

## Q2. Dead weight or capability? Decide.

**Dead weight. Retire it.**

The capability was measured, not assumed. Against three pre-registered gates, the lexical lane failed all three (`entity_graph.rs:15-18`):
- G1 local recovery: 2.19 %/2.38 % vs the null control.
- G2 harm: 29 gained / 286 lost.
- G3 thematic: 2.79 points vs a ≥10 bar.

The entity graph replaced it, with readers already wired. Wiring `retrieve_related` into a route or the hook would be a ranking change, which the constraints allow only with a measurement, and the measurement that exists says it harms (G2).

The discriminating measurement already exists. Re-run `examples/graph_lane_harm_gate.rs` (G2) on a copy of today's 42k store only if someone brings a **new mechanism**. Per §3 of the brief, without a new mechanism that proposal is not admissible.

**Proposal R-CG** (days):
1. Flip the default to `false` (`core/config.rs:127`, `server/config.rs:309`).
2. Fix the stale docs:
   - `server/config.rs:296-304` still cites 1.3 GB / 1.5 GB / 9–12 min.
   - It names a `--no-concept-graph` flag that does not exist; the real form is `--concept-graph false`.
   - `core/config.rs:89` (consolidation claim) and `memory.rs:389-391` (snapshot claim) are false.
3. Then, as a separate commit, delete the maintenance call sites and `retrieve_related`:
   - Either alias the trait method to `retrieve_semantic` or remove it from `MemoryService`.
   - Move `graph.rs`, `graph_lane*.rs` and their examples behind an `eval-lexical-graph` feature, or delete them, citing the C48/G1–G3 record.
   - Retiring the code is ~3.5 k LOC that the gate compiles and tests on every run.

## Q3. Spec-33 design and WIP: defects and traps

| id | where | what | why | sev | conf | fix |
|---|---|---|---|---|---|---|
| **F3** | `redb_store.rs:1513` (inside `impl RedbStore` :1402-1830), call at ~:1501 | `deserialize_relation` is an associated fn called without `Self::` | E0425 under `entity-graph`, the **default** feature (`xtask/features.rs`), so the workspace does not build. `rustfmt --check` also fails on it and on `graph_retrieval.rs:283`. | critical | high (Rust scoping rule; no build since 20:39, files edited 20:56/21:01). Settle: `cargo check -p agent-memory-core --features entity-graph` | Move it to module scope, then run `fmt` |
| **F4** | `code_index.rs:55` (`index_repo(store: &RedbStore, root: &Path, …)`), spec R1 | The indexer needs both the store handle and the repo filesystem in one process | The service on host has no `/projects`. The CLI cannot open the live store (OPS-011). As specified, `amem index` runs in **neither** place. | critical | high (measured `ls` on host; OPS-011) | **Split the work.** `amem index <path>` runs codeidx **client-side** (in hermes, where the repos are): it `GET`s the server's per-file hashes and `POST`s only changed `FileFacts` plus the list of deleted paths. The server stores the facts and rebuilds the code graph. This also gives NEED-008 a cheap hook client. |
| **F5** | `redb_store.rs` `replace_code_graph` (doomed scan of `CODE_*` / code kinds), `code_index.rs:62,74`, `schema.rs:138` | Replace is **not repo-scoped**, and `CODE_FILES` is keyed without the repo | Indexing repo B deletes repo A's code entities and relations. Equal paths (e.g. `crates/core/src/lib.rs`) share one `CODE_FILES` row across repos. Breaks "grafo no grafo" for more than one codebase. | high | high (read) | Key `repo\0path`. Ownership is by the item-key prefix `code/<repo>/`, which is what spec D2 already says. |
| **F6** | `replace_code_graph` ITEMS/CODE_FILES blocks | A deleted file's `ITEMS` row and `CODE_FILES` row are never removed (insert only) | Violates the spec R5 exit criterion "a deleted file's nodes… disappear". Leaves ghost items in `live_items`. | high | high | Delete rows for paths absent from the walk, in the same transaction |
| **F7** | `code_index.rs:178-189` + raw `ITEMS` insert | Code items are `Global`, `importance 0.5`, `timestamp now()` on **every** run, and written without `TOPIC_INDEX`/`TAG_INDEX`/`GLOBAL_KEYS`/`VECTORS`/fulltext | Breaks store invariants. Consolidation will decay, merge or evict them as memories. A Global item can surface in every topic's search: a **ranking change with no measurement**. | high | medium. Settle: index a fixture into a copy, then run the hook query battery and `consolidate --dry-run` before and after | v1: **no items**, because the graph and `CODE_FILES` carry everything. If items come later, use the normal upsert path, topic `code/<repo>`, non-Global, excluded from the hook. |
| **F8** | Spec R3/D3 (same `ENTITY`/`RELATION` tables) × readers in §1.4 | Code rows flow into every corpus reader: graph-context lexical match, graph-lane `.items` union (returns code items to the hook), topics (`code` becomes a topic), and the per-request dump | (a) Ranking/injection change without measurement. (b) Per-request dump cost grows with the code: graphify counts demo-repo alone at 7 781 nodes / 16 487 edges, against a corpus of ~11 k entity slots. | high | medium. Settle: hook battery plus timing on a copy with demo-repo indexed | Separate tables (below), or at least every corpus reader filters `kind == related && !CODE_*` |
| **F9** | `code_index.rs:142-152, 256-263` | Calls resolve by **globally unique final name**, with no scope | False positives: `x.insert()`, `.parse()`, `.load()` resolve to the one repo fn with that name. False negatives: `new`, `run`, `build` are dropped as ambiguous. Both corrupt "what does this change touch?". | medium | high (mechanism) / unmeasured (rate). Settle: callers precision/recall vs `demo-repo graph callers` on 50 sampled symbols of demo-repo | Filter candidates by the caller file's `use` imports, then same module, then same crate, then unique-global. demo-repo's `rust/scopes.rs:38-110` is the reference. |
| **F10** | `code_index.rs:156-160`, `:324-326` | The module map is global: `module_of` strips to `src/`, so every crate's `lib.rs`/`main.rs` is module `""`, and `core/config.rs` and `server/config.rs` are both `config`. First wins (BTreeMap order). Cross-crate `use agent_memory_core::…` is dropped as external. | `use crate::config` in the server resolves to the core's file. No cross-crate import edges, which are exactly the edges blast radius needs in a workspace. | medium | high | Key modules by (crate root, path). Map workspace package names to crate roots. |
| **F11** | `entity_graph.rs:133` (`normalise` lowercases) used for code keys (`code_index.rs:168,207`) | `mod foo`/`struct Foo` and `const MAX`/`fn max` collapse into one node, and the `impl Type` node collides with `struct Type` | Violates D1 ("identity = qualified path"). Merges unrelated nodes and edges. | medium | high | Do not normalise code keys: use the exact path, with a namespace suffix for type vs value if needed |
| **F12** | `replace_code_graph` `et.insert(normalise(name))` | No collision check against non-`CODE_` rows | A corpus entity with the same key is silently overwritten, then deleted on the next run | low | high (mechanism), low (likelihood, given the `repo:` prefix) | Refuse on collision |
| **F13** | `entity_graph.rs` `RelationRecord` (`kind` mid-struct) + `redb_store.rs` `deserialize_relation` | Every legacy row is parsed twice (new fails, then legacy) **on every request**, through the per-request dump. A mis-parse that succeeds is practically excluded (it would need length-field coincidences), but the design is fragile. | Per-request CPU, and a silent-format trap for the next field | medium | high | One-shot migration at open, with the schema version in `META`. Or, preferred: do not change `RelationRecord` at all, using separate code tables. |
| **F14** | `code_index.rs:94-96`, `replace_code_graph` | "Incremental" covers parsing only. Each run reads all `CODE_FILES` facts, re-resolves, and rewrites every code row in **one** write transaction that scans all `ENTITY`+`RELATION` rows, corpus included, under redb's single writer. | Correct (demo-repo also rebuilds whole: `cache.rs:148`), but spec R5's wording ("its entities and relations are removed and re-added") describes something else. The write-lock hold blocks `store_insight`. | medium | medium. Settle: time the transaction on demo-repo, with hook p95 during the run | Amend the spec: *parse incremental, resolve global, graph derived*. See the design below. |
| **F15** | Spec R7, NEED-006(e) | Count reconciliation vs demo-repo (`defs 4052 / edges 11524`) | The definitions differ. demo-repo's defs exclude mod/impl/type/trait-method and include variants. demo-repo's edges are `(symbol, file, kind)` over Defines/Constructs/Consumes/…, with no `contains`. amem's edges are dominated by `contains`. Count parity can never hold and proves nothing. | medium | high (from demo-repo source: `lib.rs:140-150`, `cache.rs:174-181`) | Q4 |
| **F16** | `code_index.rs:217,233,354,366`, `:339`, `:98-111` | `let _ = from_key` / `let _ = id` dead bindings. `#[allow(clippy::too_many_arguments)]` on a 7-arg fn (the lint fires above 7, so the allow suppresses nothing; this repo's rule is to never add allows). `reparsed: parsed` is set twice. | Hygiene against the zero-lint rule | low | high | Delete them |

**Recommended design correction for D3** (it resolves F4, F5, F6, F8, F13 and F14 together):

> **Persist only per-file facts; derive the graph in memory.**
>
> - `CODE_FILES[(repo, path)] = {sha256, FileFacts}` is the source of truth. A file owns exactly one row, which is D2 made literal.
> - The server keeps an in-memory `CodeGraph` per repo, rebuilt from those rows whenever a repo's generation counter moves. Resolution runs over stored facts and needs no parse. Expected cost: milliseconds to tens of milliseconds for 575 files. **Unmeasured — this is the first thing to measure.**
> - Consequences:
>   - NEED-007(b)–(e) hold **by construction**: inbound edges are re-resolved, deleted files lose their row, and incremental ≡ full because there is only one derivation.
>   - No `kind` field in `RelationRecord`, no migration, no corpus readers touched, no dump cost added.
>   - Sessions still answer "from amem alone" through `/v1/code/*` and MCP tools.
> - This is the same choice spec-05 R6 made for the concept graph (derive from the source of truth; don't persist the derivation), for the same reasons.
>
> If materialised rows in `ENTITY`/`RELATION` are still wanted ("graph in the graph"), add **bridge edges only**: a corpus entity that names a code symbol, `kind = mentions`. That is a few hundred rows, not 16 k.

## Q4. Duplication with demo-repo-graph: keep two, vendor, or share?

There are already **three** syn call graphs in reach:
- demo-repo-graph: 1 928 src LOC.
- amem codeidx + code_index: 1 050.
- `xtask/dead_code.rs`: 854.

Depending on demo-repo-graph directly is impractical:
- It pins `syn = "3"` and `sha2 = "0.10"`; amem uses syn 2 and sha2 0.11.
- It reads `include_str!("../../../Cargo.lock")` (`cache.rs:16`).
- It shells out to `git` (`files.rs:31`).
- Its edge model is `(symbol, file, kind)`, not caller→callee pairs. `Graph.calls` is separate.
- It would couple amem's gate and deploy to another repo's layout.

**Recommendation:** keep amem's extractor, because it owns the stored `FileFacts` contract and the `contains`/`case_of`/`imports` model the operator asked for. **Port demo-repo's scope resolution** (`rust/scopes.rs`, `visit.rs:320-347`) into amem's resolver; it is the part where demo-repo is better. Later, `xtask/dead_code.rs` can consume codeidx facts, so two implementations of the same parse collapse into one inside amem.

**Acceptance is not count parity (F15).** Replace NEED-006(e) with three checks on the same tree, same day:
1. **Defs parity on the common subset** {fn, method, struct, enum, variant, trait, const, static}, with each delta *named* (e.g. demo-repo's `Ty::m` key merging across modules at `defs.rs:255`).
2. **Callers agreement** with `demo-repo graph callers` on 50 sampled symbols: report precision and recall. Suggested bar: recall ≥ 0.9 of demo-repo's resolved calls, and precision measured, not assumed.
3. **Time:** a cold index of 575 files ≤ 2 × 1 022 ms (client-side parse plus server derive, reported separately). Warm run: `reparsed: 0`.

## Q5. Ranking the open register by value ÷ risk

| rank | item | value | risk | why |
|---|---|---|---|---|
| 1 | **New: in-memory entity-graph snapshot** (F2) | high: ≈1.3 s off **every** LLM call through the hook | low: derived, swap on load | Prerequisite for every other graph item. It is the item that makes projects flow today. |
| 2 | **New: entity-graph freshness** (F1): incremental extraction of pending items in the idle window, needing NEED-003 (minimal) + DEF-005 | very high: 2.8 % → majority coverage | medium: LLM cost, population choice (DEF-004), merge parity | This is "topics never analysed" |
| 3 | **NEED-006 + NEED-007**, on the corrected design (Q3) | high: the operator's biggest missing capability | medium | Only after F3/F4/F5 are fixed in the spec |
| 4 | OPS-011 (`amem graph --base-url`) + OPS-012 (canary `pending-deploy`, plus assert a clean `build_id == HEAD`) | medium: an honest gate | low | Days |
| 5 | Retire the concept graph (R-CG) | medium: less to gate, fewer false docs | low | Days |
| 6 | NEED-008 (commit → queue → drain) | medium | low once 3 exists | Its client is the same `amem index` |
| 7 | DEF-004 (ledger rows) | decides 2's denominator | needs an operator decision | — |
| 8 | NEED-004 (persist HNSW) | boot time, not the graph | medium | Out of graph scope |

**The single item that matters most for projects to flow is rank 1, followed immediately by rank 2.** A graph that is consulted on every LLM call, costs ~1.3 s, and knows 2.8 % of the corpus is the current bottleneck. The code graph is the biggest *new* capability, but it lands on the same reader architecture and would inherit both problems.

## Q6. Retire or delete, with evidence

| target | evidence | action |
|---|---|---|
| `ConceptGraph` maintenance in `memory.rs` (5 sites) + flag default `true` | Off in prod; failed G1/G2/G3; no reader | Default `false` now; delete in a follow-up |
| `AgentMemory::retrieve_related` + `MemoryService::retrieve_related` + `client.rs:462` | No route or tool; the client already forwards to search | Delete, or make it an alias of `retrieve_semantic` |
| `graph_lane.rs`, `graph_lane_paired.rs` (+ 7 `examples/graph_*`) | Eval-only, for a retired artefact | Feature-gate as `eval-lexical-graph`, or delete with the ledger as the record |
| `entity_reader::{entity_by_name, neighbours, degree_histogram, query_terms}`, `graph_retrieval::graph_lane_items` | Examples or doc comments only | Keep only if the examples are kept; otherwise delete |
| Stale docs: `server/config.rs:296-304`, `core/config.rs:89`, `memory.rs:389-391`, `entity_graph.rs` header | Contradicted by code (see Q1, Q2) | Fix in the R-CG commit |
| WIP `RelationRecord.kind` + `deserialize_relation` + `replace_code_graph` (if the derived design is adopted) | F3, F5–F8, F13 | Do not commit. Replace them with the `CODE_FILES` facts + derived graph. |

## Q7. The minimum ordered set of changes and their gates

| # | change | gate (in addition to `cargo xtask gate`) | size |
|---|---|---|---|
| 1 | **Entity-graph snapshot in memory**. `Arc<ArcSwap<EntityGraphSnapshot>>`, built at boot (after the listener, like the vector index) and swapped after `replace_entity_graph`. All five facades read it. | A parity test: snapshot equals `dump_entity_graph()` after load. Live: graph-context p50 < 50 ms (from 0.68 s). The canary asserts a latency ceiling. | 1–2 days |
| 2 | **Canary/identity**: probe graph-lane, node and path; red if `build.git_dirty` or `build_id ≠ HEAD`; a `pending-deploy` verdict (OPS-012). `amem graph --base-url` (OPS-011). | `falsify` proves each new probe can go red | 1 day |
| 3 | **R-CG**: concept-graph default off and docs corrected | `integration_concept_graph_flag.rs` updated; boot log shows no rebuild | 0.5 day |
| 4 | **Amend spec-33** (Opus): client-side extraction, repo-scoped `CODE_FILES`, derived in-memory code graph, no items in v1, no `RelationRecord` change, scope-aware resolution, acceptance per Q4. Fix or drop the WIP so the tree compiles (F3). | Spec review; `cargo check --features entity-graph` green | 1 day |
| 5 | **Implement spec-33 (amended)**: `amem index` (client), `GET/POST /v1/code/:repo/files`, a derived `CodeGraph`, `/v1/code/:repo/{node,callers,touch}`, MCP `code_touch`. Tests: NEED-007 (a)–(f), with (e) parity structural. | demo-repo: defs parity on the common subset with named deltas; callers recall ≥ 0.9 on 50 symbols; cold ≤ 2 044 ms; warm `reparsed:0`; `touch` answers a real diff with graphify and node off PATH | 4–6 days |
| 6 | **Entity freshness**: a minimal NEED-003 runner (lease plus idle gate) draining `pending_items` through extraction into an incremental merge, with DEF-005 parity | `incremental == rebuild` parity test; coverage metric rises overnight; hook p95 unaffected | 1–2 weeks (LLM cost plus the DEF-004 decision first) |
| 7 | **NEED-008**: git hooks enqueue paths, and the drain runs `amem index` | A hook run on a one-file commit adds < 50 ms; triple enqueue is a no-op | 1–2 days after 5 |

Items 1–4 take days and can be done this week. Items 5–6 are each about a week.

---

# Part 3: The impact proof

## 3.1 What can be observed today (run on 2026-12-15)

```
B=http://192.0.2.10:7420
curl -s $B/v1/health | jq '.flags, .store.live_items, .build.build_id'
  → entity_graph_serving true · 42613 · "0.1.0+ecfaeac.dirty"
curl -s $B/v1/graph/topics | jq '.count, ([.topics[].items]|add)'
  → 170 · 1184                     # items cited by ≥1 entity
curl -s $B/v1/graph/node/redb      → TECHNOLOGY, merged descriptions, items, degrees (0.16 s)
curl -s "$B/v1/graph/path?from=Gate&to=pidag"  → found, 1 hop (0.22 s)
curl -s $B/v1/graph/node/NoSuch    → 404
curl -w '%{time_total}' "$B/v1/memory/workspace/graph-context?q=redb%20single%20writer&k=6"  → 0.67–0.79 s
curl -w '%{time_total}' "$B/v1/memory/workspace/graph-lane?q=redb%20single%20writer&k=4"     → 0.56–0.59 s
curl -w '%{time_total}' "$B/v1/memory/workspace/search?q=redb%20single%20writer&k=4"         → 0.022–0.033 s
```

## 3.2 The daily loop: "what does this change touch?"

| step | worker action | today | missing |
|---|---|---|---|
| 1 | `git diff --name-only main..HEAD` | works (git) | — |
| 2 | Ask amem for the changed files' symbols and their callers | **nothing**: there is no code graph | spec-33 step 5 (`/v1/code/:repo/touch`) |
| 3 | Ask which design knowledge concerns those modules (e.g. "redb single-writer") | **works**: `node redb`, graph-context | Freshness: anything written after the extraction is invisible (2.8 % coverage) |
| 4 | The hook injects that context into the next LLM call | works, **≈1.3 s per call** | Snapshot (Q7 #1) |
| 5 | Navigate from the touched symbol to its corpus decisions ("graph in the graph") | nothing | Bridge edges `mentions` (Q3 design note) |
| 6 | Index refreshes on commit | nothing | NEED-008 |

## 3.3 Metrics readable in under a minute

| metric | how it is computed | today |
|---|---|---|
| **Corpus coverage** | `sum(/v1/graph/topics .topics[].items) ÷ /v1/health .store.live_items` | **1 184 / 42 613 = 2.8 %**. The denominator choice (DEF-004: knowledge vs ledger rows) must be made once and written into the metric. |
| **Graph query latency** | `curl -w %{time_total}` on graph-context ×5, median; the canary should record it | **0.68 s** (search: 0.025 s) |
| **Graph size** | entities, relations, and entities with degree > 0. Today available only from `amem entity-graph status` on a copy; propose `GET /v1/graph/stats` reading from the snapshot. | Entity slots across topics: 11 453. Relations: not exposed over HTTP. |
| **Code-graph freshness** (after spec-33) | `CODE_FILES` rows whose hash ≠ working tree, from the `amem index --dry-run` client | n/a |

## 3.4 The fastest demonstrable win

The in-memory snapshot (Q7 #1). It is one curl loop before and after: graph-context goes from **~0.7 s to tens of milliseconds** on every LLM call the hook makes, and `GET /v1/graph/stats` (the counts above) can ship for free alongside it. That is visible in seconds and requires no ranking change. The target figure is unmeasured until it is built; the before figure is measured.

## 3.5 What "the graph works" means, observably, per mode

| mode | observable criterion |
|---|---|
| Hook (injection + lane) | graph-context and graph-lane p50 < 50 ms; a fixed query battery returns ≥1 entity for every query; the canary is red otherwise |
| Navigation (operator, sessions) | `node`/`path`/`topics` answer over HTTP **and** CLI (`--base-url`) against the live service; an entity extracted from an item written yesterday is findable today |
| Coverage | coverage ≥ an agreed bar over the agreed denominator, rising overnight with no 5xx (NEED-003 acceptance) |
| Code graph | `amem index` on demo-repo within 2× demo-repo; warm `reparsed:0`; `touch <diff>` lists symbols, callers and files, with callers recall ≥ 0.9 vs demo-repo; another repo's graph is unaffected by indexing this one |
| Freshness | a one-file commit is reflected in the code graph after the next drain; the last reconciliation time is visible |
| Honesty | the serving `build_id` equals the gated commit and is not dirty |

---

## 4. Ranked proposals, the single next action, its cost and its gate

1. **Entity-graph snapshot in memory** (F2). Removes ≈1.3 s from every hook call; prerequisite for everything else.
2. **Fix spec-33 before writing more code** (F3, F4, F5, F8, F15). Client-side extraction, repo-scoped facts, a derived graph, no `RelationRecord` change, acceptance by callers agreement rather than counts.
3. **Entity-graph freshness**: NEED-003 minimal + DEF-005 + a DEF-004 decision. Turns 2.8 % coverage into a graph that knows the corpus.
4. **Implement spec-33 (amended)**, then NEED-008.
5. **Honest gate**: OPS-011, OPS-012, and canary assertions on build identity and the graph-lane, node and path probes.
6. **Retire the concept graph** (default off, then delete) and fix the four stale docs.

**Single next action:** Q7 #1, the in-memory entity-graph snapshot. Build it at boot, swap it after `entity-graph load`, and route all five facades (`memory.rs:1172-1370`) to it instead of `dump_entity_graph()`.
- **Cost:** 1–2 days; Sonnet implements against a spec. The spec must state the swap semantics and the parity test.
- **Gate:**
  - `cargo xtask gate` green.
  - A new test proving the snapshot equals `dump_entity_graph()` after a load and after a reload.
  - The canary records graph-context latency and is red above 100 ms.
  - Deployed from a clean commit (`git_dirty=false`, `build_id` = that commit), then a live before/after of the §3.1 curl loop.

**In parallel (Opus, ~half a day):** amend `specs/33-…` per Q3/Q4, and keep the WIP out of the tree until it compiles (F3).
