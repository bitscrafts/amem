# amem — whole-codebase review for defects and optimizations (2026-12-16, HEAD `22a1caf`)

> **Status: review (dated record).** Kept for provenance; it describes the state at its own date, not the current system — see `docs/INDEX.md` for the catalogue and `HANDOFF.md` for current state.

## Context

The operator asked: *«podemos tambem chamar uma analise ao opus para rever toda a codebase do amem. a procura de otimizações e possiveis defeitos»*.

amem is a live service on `host`, and every Hermes session depends on it: one ledger write per tool call, plus graph context on every LLM call. This document reviews the tree as it stands at HEAD. It is not a diff review.

How the review was done:
- The tree was read only. Nothing was built, nothing was run, and no call was made to the live service.
- Six reviewers read slices of the code line by line: core/memory, store/consolidate/HNSW, graphs, code-index/LLM, server/MCP, and tests/xtask.
- I then re-read the load-bearing lines myself.

Evidence tags:
- **V**: I re-read the cited lines myself.
- **R**: a reviewer read the mechanism and quoted it, but I did not re-read it.

Severity is one of blocker, major, minor or nit. Confidence is H, M or L. Every finding below High confidence names the one measurement that would settle it.

---

## Table of contents

- **Part 1 — Dossier**
  - 1.1 Coverage table
  - 1.2 Not covered
  - 1.3 The system explained
  - 1.4 Where the brief is wrong
- **Part 2 — Findings and proposals**
  - 2.1 Ranked findings
  - 2.2 Detail on the top ten
  - 2.3 Optimizations (Q2)
  - 2.4 Dead and stale code (Q3)
  - 2.5 Test and gate blindness (Q4)
  - 2.6 Design-level proposals
  - 2.7 Measurement plan, with pre-registered thresholds
  - 2.8 Risks, ordering traps, and what not to do
- **Part 3 — Impact proof**
  - 3.1 What you can observe today
  - 3.2 The daily loop
  - 3.3 Metrics readable in under a minute
  - 3.4 The fastest demonstrable win
- **End**: the ranked proposals, the single next action, its cost and its gate

---

# PART 1 — DOSSIER

## 1.1 Coverage table

| file(s) | what it does | state | findings |
|---|---|---|---|
| core/src/memory.rs (2922) | `AgentMemory` facade: write path, search, rebuilds, usage flush, code apply, consolidate driver | **suspect** | F05 F06 F11 F12 F13 F15 F24 |
| core/src/consolidate.rs (2246) | merge (L1/L2), LLM plans, decay, rescore, type backfill, eviction | **suspect** | F03 F21 |
| core/src/store/redb_store.rs (2079) | redb CRUD, archive lifecycle, entity/code graph writes, heal-and-retry | **suspect** | F03 F14 |
| core/src/store/schema.rs, store/mod.rs | table definitions, re-exports | healthy | — |
| core/src/graph_retrieval.rs (1869) | the entity-graph lane behind `/graph-lane` (seeds → hops → items → rank) | suspect (performance) | F19 |
| core/src/graph.rs (1796) | concept co-occurrence graph: rebuild, incremental index/remove, `related`/`expand_query` | **suspect** | F05 F11 F12 F13 F22 F24 |
| core/src/graph_lane.rs (700), graph_lane_paired.rs (1079) | evaluation harness for the closed lexical lane | **dead in production** | F24 |
| core/src/llm/mod.rs (1308), prompts.rs, validator.rs | Ollama/OpenAI client with retries; conflict/merge prompts; semaphore-bounded validation | **suspect** | F08 F16 F18 |
| core/src/vector/hnsw_backend.rs (1005) | in-memory HNSW, int8 side map, write journal, dump/restore of the cache | **suspect** | F05 F14 |
| core/src/vector/backend.rs, vector/mod.rs | the `VectorBackend` trait | healthy | — |
| core/src/vector/qdrant_backend.rs | every method is `todo!()` | **dead** | F24 |
| core/src/quantize.rs | per-dimension int8 codebook | healthy (nit: it adds memory; it is not a 4× cut) | F24 |
| core/src/code_index.rs (943) | code-graph delta writer, extractor-version check, call resolution | **suspect** | F07 F20 |
| codeidx/src/lib.rs (781) | `syn` extractor: symbols, calls, macros, imports | **suspect** | F07 |
| core/src/synthesis.rs (897) | cluster selection and validation of synthesis drafts | healthy (reachable only with `synthesise:true`) | — |
| core/src/eval.rs, grade_gate.rs | evaluation arithmetic | dead in production (examples only) | F24 |
| core/src/client.rs (518) | reqwest REST client (`client` feature) | dead in production; no timeout | F24 |
| core/src/maintenance.rs (434 at HEAD, +106 uncommitted) | drain: lease → idle gate → extraction → merge | **suspect** | F08 F09 |
| core/src/entity_graph.rs | records, `GraphBuilder`, `graph_key`/`normalise`/`is_code_node` | suspect | F02 F10 |
| core/src/entity_graph_io.rs | cache reader, dump records | healthy | — |
| core/src/entity_graph_nav.rs | node, path, topics, scope, coverage split | **suspect** | F02 F04 F10 |
| core/src/entity_reader.rs | query terms, entity matching, ranking of the context | **suspect** | F02 F10 F19 |
| core/src/entity_snapshot.rs | boot-time immutable snapshot | suspect (memory: entities and relations held twice) | F19 |
| core/src/search.rs | RRF, decay ladder, usage multiplier | healthy (nit: `Utc::now()` per candidate) | — |
| core/src/fulltext.rs | tantivy BM25, writer mutex, commit, version stamp | **suspect** | F04 F06 F11 F13 |
| core/src/condense.rs, types.rs, config.rs, error.rs, lib.rs, embedder.rs | pure logic, data model, config, errors, embedder | healthy (docs stale: lib.rs:10, config docs) | F24 |
| core/src/conflict.rs | negation-conflict heuristic, O(n²) scan per topic | unmeasured | F21 |
| server/src/main.rs | CLI dispatch, boot, `axum::serve` | **suspect** | F06 F09 |
| server/src/auth.rs | bearer middleware | **suspect** | F01 F16 |
| server/src/routes/mod.rs | router assembly, auth layering, 64 MiB body limit on `/v1/code` | suspect | F01 |
| server/src/routes/{search,related,graph_context,graph_lane,graph_navigation}.rs | read routes | **suspect**: `k` and `max_visited` are not bounded | F04 |
| server/src/routes/{insights,upsert,items,tags,catalog}.rs | write routes and the remaining reads | suspect | F01 F23 |
| server/src/routes/consolidate.rs | consolidate route plus the new audit log | **suspect** | F01 F16 |
| server/src/routes/code.rs | code ingest, purge, file states | suspect | F07 |
| server/src/routes/health.rs | health (no auth) | minor | F17 |
| server/src/config.rs | clap; every store-opening subcommand defaults `--data-dir` from `AGENT_MEMORY_DATA_DIR` | **suspect** | F09 |
| server/src/entity_graph_cli.rs, code_cli.rs, graph_cli.rs | CLI arms | suspect | F09 |
| server/src/metrics*.rs | metrics report, append, backfill | suspect (backfill truncates the live file) | F09 |
| server/src/identity.rs, logging.rs, build.rs, state.rs, error.rs, lib.rs | identity, logging, state | healthy (error.rs: raw core text in 500s) | — |
| mcp/src/tools.rs (1386) | 7 tools, each with its own copy of the auth check | suspect | F17 F23 F24 |
| mcp/src/lib.rs | rmcp router; `.disable_allowed_hosts()` | suspect | F01 |
| mcp/src/config.rs | `McpConfig`, which nothing constructs | **dead** | F24 |
| xtask/src/* | the gate: lint, fmt, features, test, canary, dead-code, falsify | **suspect** | F25 |
| core/tests (34 files), server/tests (12), mcp/tests (4), src `mod tests` | behaviour tests | mixed | F25 |
| core/examples (28), benches | probes and manual gates | unmeasured (compiled, never run) | F25 |

## 1.2 Not covered

| what | why |
|---|---|
| The bodies of the large integration tests (`integration_graph_lane.rs`, `integration_fulltext_key_terms.rs`, `core/tests/code_index.rs`) | Sampled for what they assert, not read line by line |
| Test modules of `consolidate.rs` (after line ~1944) and of `mcp/src/tools.rs` (lines 1000–1386) | Skimmed only |
| 28 examples and the benches | Headers and structure only |
| `deploy/*` scripts, `scripts/*.py`, `specs/` | Only grepped: unit environment, cron options, auth headers |
| Hermes hooks under `/root/.hermes/hooks/` | Only grepped for `Authorization`/`bearer` (nothing found) |
| The live config and journal on host | Out of bounds for this review, so every live-state claim carries a measurement |
| A dependency audit (`cargo audit`), `Cargo.lock` versions | No cargo allowed. tantivy 0.22.1 and hnsw_rs 0.3.4 were checked only for allocation behaviour |
| PLAN.md and ARCHITECTURE.md against the code | Not reconciled |
| The uncommitted diff (see W1) | Read once, at 13:29Z. It is not part of HEAD |

## 1.3 The system explained

**Data model (redb, `crates/core/src/store/schema.rs`):**
- `items` is the source of truth: a bincode `MemoryItem` holding content, topic, tags, scope, importance and timestamp.
- `vectors` holds the raw f32 embeddings; the boot HNSW is built from them.
- `pending_vectors` holds embeddings from before calibration.
- `archive` holds `ArchiveEnvelope{item, archived_at}` keyed by item key. **There is one slot per key, so a second archive overwrites the first (F03c).**
- `global_keys` indexes Global scope. `meta` is a key-value store. `usage` holds per-key surfaced/read counters.
- `entity` and `relation` hold the entity graph and the code graph (`CODE_*` types; `calls`, `contains`, `imports`, `case_of` and `mentions` kinds). They are joined through the by-item and by-entity multimaps.
- `code_files` holds one JSON `CodeFileState` per `repo\0path`.

**Write path (`memory.rs:828-876`), in order:**
1. Embed in-process (ONNX inside `block_in_place`).
2. One redb transaction holding the item and its vector.
3. HNSW insert, recorded in the journal when a rebuild is in flight.
4. Add the document to the tantivy writer (no commit here).
5. `graph.index_item` under the concept graph's **write lock**, with its `let _ =`.
6. Notify the commit task.

The commit task commits tantivy every 64 documents or 500 ms, and flushes the usage deltas.

Ledger rows go through **exactly this path**: every tool call pays for an embedding, an HNSW insert, BM25, and a concept-graph insert (F12).

**Background work:**
- The boot rebuild is deferred: the HNSW is restored from the cache, or fully rebuilt in about 5 s, and only then is the concept graph rebuilt from all items (about 15 s).
- The commit task described above.
- Consolidation runs from the nightly cron (`deploy/cron/amem-consolidate-cron.sh`: `rescore_importance`, `infer_types`, `archive_grace_days 365`, `synthesise`). It covers merge, LLM plans, decay-archive, a tombstone-triggered `maybe_rebuild`, and an optional recalibration rebuild.
- The CLI drain and the (uncommitted) import, run against copies.

**Derived indexes and caches** (redb is the truth; each of these is rebuilt from it):
- HNSW, plus a dump under `<data>/hnsw-cache/`.
- Tantivy. It is **not** reconciled at boot except after a schema or version change (F06).
- The concept graph.
- The entity snapshot. It is reloaded on a code apply, otherwise only at boot.

**Retrieval path:**
- `/search` embeds the query, runs the HNSW and BM25 lanes on two OS threads (`over_fetch = max(3k, 20)`), fuses them with RRF (k=60), then batch-reads the items. The topic filter is applied **after** fusion, followed by decay, a sort and a truncate.
- `/graph-context` and `/graph-lane` read the entity snapshot, score lexically against every entity, and hydrate the items from redb.
- `/related` uses the concept-graph expansion. Its evaluation failed (7/24 against 15/24).

**Client surfaces:**
- REST `/v1/*` sits behind a bearer middleware that is **a no-op when no token is configured**.
- MCP `/mcp` is merged outside the middleware, with an auth check copied into each tool, and rmcp's allowed-hosts check disabled.
- The `amem` CLI: some arms make HTTP calls, others open a store directory.

**Operations:**
- A systemd unit (`deploy/systemd/amem.service`) binds 0.0.0.0:7420 with no token line.
- Cron runs a backup and the consolidation.
- The canary is `cargo xtask canary`.
- `disk-guard` warns at 85 %.

**Tests and gate:** `cargo xtask gate` runs usage-check, lint (clippy `--all-features`), fmt, features (a byte-grep of a binary), test (`--workspace` and `--workspace --all-features`) and canary (HTTP 2xx on health and graph routes, no auth). F25 covers what it cannot see.

## 1.4 Where the brief is wrong

| # | brief or record says | the tree says | evidence |
|---|---|---|---|
| W1 | "working tree: only untracked `specs/checks/__pycache__/`" | At 13:26Z, after the 13:24 snapshot, **another session modified** `crates/core/src/maintenance.rs` (+106), `crates/server/src/config.rs` (+11) and `entity_graph_cli.rs` (+17). The change adds `amem entity-graph import --from <copy> --data-dir <LIVE>`, which calls `replace_entity_graph` on the live store with no backup, and `if let Ok(..) = store.dump_entity_graph()`, which swallows the error. Findings on those three files describe the working tree, not HEAD. | `git status` / `git diff` at 13:29Z |
| W2 | "concept graph default ON" | The code default is `true` (`core/config.rs:129`, `server/config.rs:382-388`). But the **versioned unit sets `AGENT_MEMORY_CONCEPT_GRAPH=false`** (`deploy/systemd/amem.service:64`), and two doc comments still say OFF (`server/config.rs:372-379` "this makes the default match", `memory.rs:437` "default OFF since 2026-12-15"). Whether it is on in production depends on the unit actually deployed. | Settle: on host, `systemctl --user cat amem \| grep CONCEPT`, and look for `concept graph rebuilt … (background)` in the boot journal |
| W3 | "`POST /v1/memory/consolidate` is the only API path that can archive/evict" (Q5; `routes/consolidate.rs:200-202`) | It is not. `DELETE /v1/memory/:topic/items/*key` archives any key and ignores `:topic` (`routes/items.rs:150-166`). The MCP `consolidate_memory` tool does the same work as the route. The **nightly cron** posts a consolidate. With no token set, so can any host on the LAN. The new audit line covers only the REST consolidate route. | V |
| W4 | "callers recall 1.000 on the F15 sample" | It is true only for the sample. **0 of the 27 sampled symbols contain an uppercase letter.** Every method (`…::Type::method`), struct, enum and trait node returns `neighbours: []` from `node_view` (F02). | `docs/ops/F15-callers-f9next2-2026-12-16.json`; `entity_reader.rs:340-345` |
| W5 | "telemetry excluded from extraction" (Q1) | It is excluded only in `maintenance.rs:122`. The concept graph indexes every ledger row (`memory.rs:494-499`, `:866`). HNSW and BM25 embed and index every ledger row. Ledger rows are `scope: Global`, so they compete in every topic's candidate pool (`memory.rs:1124-1135`). This is not a contradiction of Q1, whose scope was coverage and extraction, but it is the largest gap Q1 left. | V |
| W6 | CLAUDE.md: "qdrant-ready … switching is a config change" | `VectorBackendKind::Qdrant` hits `todo!("QdrantBackend::connect — Stage 2")`, which panics at boot. Every backend method is `todo!()`. | `memory.rs:623-626`; `vector/qdrant_backend.rs` |
| W7 | CLAUDE.md: "clippy at zero, never by adding an allow" | The rule is met by blanket allows: `#![allow(dead_code)]` at module level in `memory.rs:22` (2922 LOC), `graph.rs:51` and `mcp/src/tools.rs:34`. They hide real dead code (`retire_hubs`, `save`/`load`, `McpConfig`, …). | V |
| W8 | CLAUDE.md: "run `graphify query` first" | `graphify-out/` dates from **2026-09-23**. It predates the code graph, the snapshot, NEED-004 and the drain, so it would mislead. | `ls -la graphify-out` |
| W9 | OPS-017: "the ~34 ms is embedding + HNSW insert + fulltext + item write" | The list leaves out the concept-graph `index_item`, which runs under a write lock with a linear `find_edge` per pair (when enabled), and the usage flush, which holds a `std::Mutex` across a redb read and write transaction. Both are candidates for the unexplained 11 ↔ 44 ms. | F11 |
| W10 | `lib.rs:10` "**Status**: skeleton only" | Stale by three months. `entity_graph_nav.rs:22` cites `docs/ops/DEF-004-LEDGER-IS-TELEMETRY-2026-12-16.md`, **which does not exist**. | V |

---

# PART 2 — FINDINGS AND PROPOSALS

## 2.1 Ranked findings (worst first)

| id | title | where | sev | conf | ev |
|---|---|---|---|---|---|
| **F01** | The live service very likely runs **with no authentication** on 0.0.0.0. Anyone on the LAN can archive any key, run consolidate with any options (mass archive via `decay_floor`, SSRF via `llm_config.base_url`), purge a code repo, and drive every MCP tool. DNS rebinding is possible because `/mcp` disables its allowed-hosts check. | `auth.rs:35-37`; `deploy/systemd/amem.service:33-34` (no token); hooks send no `Authorization`; `mcp/src/lib.rs:65`; `routes/items.rs:150-166` | **blocker** if no token is set | M-H | V |
| **F02** | Code-graph navigation is blind to every symbol whose path contains an uppercase letter, which means every method, struct, enum and trait. `node_view` passes the exact `graph_key`, then `neighbours()` re-`normalise`s it, which lowercases it, so the match fails. | `entity_graph_nav.rs:101-106` → `entity_reader.rs:340-345`; `entity_graph.rs:153-163` | major | H | V |
| **F03** | Consolidation destroys knowledge, against the "nothing is deleted" rule. (a) `apply_merge` overwrites the canonical body with LLM text and never archives the original. (b) `.ok()` swallows a half-applied merge, so its indexes are never refreshed. (c) A second `archive_item` on the same key replaces the earlier archived body, and the code's own warn line says "is being lost". (d) Plans do not track keys an earlier plan already consumed. (e) Writers overwrite whole items from a snapshot that is minutes old. (f) Decay has no cap on how much it archives per run. | `consolidate.rs:636-643`, `:820-830`; `redb_store.rs:646-661`; (d–f) `consolidate.rs:731-849`, `:1042`, `:1881-1909` | major | H (a–c), M (d–f) | V (a–c), R (d–f) |
| **F04** | One request can take the service down. `k` is unbounded on search, related, graph-context and graph-lane: `k*3` feeds tantivy `TopDocs::with_limit`, whose `TopNComputer` pre-allocates `2·k` entries, and hnsw `ef`. `?k=1e9` asks for multi-GB allocations, and a failed allocation aborts the process. `max_visited` on `/v1/graph/path` is also unbounded. | `routes/search.rs` (`params.k.unwrap_or(10)`); `memory.rs:1052`; `fulltext.rs:403`; tantivy-0.22.1 `top_score_collector.rs:796-803`; `graph_navigation.rs:83` | major | M | V |
| **F05** | Runtime index rebuilds lose concurrent writes. The recalibration rebuild re-embeds every item for minutes with no `begin_rebuild()` first. `maybe_rebuild` takes its snapshot before the journal opens, and rebuilds from **dequantized int8** vectors, which lowers recall and invalidates the boot cache. The concept-graph rebuild has **no journal at all**: it swaps the whole graph and drops any write made during its ~15 s. | `memory.rs:2391-2403`; `hnsw_backend.rs:906-928`; `memory.rs:488-500`, `:574-585`; `graph.rs:597-603` | major | H | V |
| **F06** | BM25 permanently loses documents. There is no SIGTERM handler or graceful shutdown, so `Drop` (the final commit) never runs on `systemctl restart`, and up to 64 documents or 500 ms of writes are lost. Nothing reconciles tantivy with `ITEMS` at boot. The version file is stamped **before** the repopulate, so a crash during a reindex leaves an empty index that is treated as current. | `main.rs:246`; `memory.rs:2730-2747`, `:681-694`; `fulltext.rs:211-216` | major | H (mechanism) | V |
| **F07** | Code-index correctness. (a) A file that fails to parse returns empty facts, so its whole subgraph and its inbound `calls` edges are wiped and stamped current until its bytes change. (b) Existing entity and relation rows are never rewritten, so `@ file:line` and the counts go stale after edits. (c) Every file's state is rewritten on each apply. (d) There is no per-repo lock, so two concurrent POSTs can each apply a delta computed against the same stale state. | `codeidx/lib.rs:164-167`; `code_index.rs:356-360`, `:384-394`; `memory.rs:~1546` | major | H (a, b), M (c, d) | V (a, b), R (c, d) |
| **F08** | Billing and quota blindness, against your rule that payment problems must be surfaced. The LLM client discards the response body ("HTTP 403" only), retries 429 three times without `Retry-After`, and has no circuit breaker. The drain has no default spend limit, the lease has a 1 h TTL with no heartbeat and the holder's `Drop` deletes a successor's lease, and its extractions are stranded if the run is interrupted. | `llm/mod.rs:372-412`; `maintenance.rs:39,66-100,394-422` | major | H | V (llm), R (drain) |
| **F09** | CLI footguns on the live store. Every store-opening subcommand defaults `--data-dir` from `AGENT_MEMORY_DATA_DIR`, the **service's** variable. The uncommitted `import` replaces the live corpus graph with no backup. `amem metrics --backfill` writes its output to the live `metrics.jsonl` by default with `fs::write`, which truncates it. | `server/config.rs:90-255`; W1; `main.rs:120-125` → `metrics_backfill.rs:332` | major | H | V |
| **F10** | The entity reader drifts. With `scope=topic`, relations are dropped whenever an entity's display name has an uppercase letter, because display names are compared with `graph_key` endpoints. The indexed matcher misses names containing `/ : +` (file paths, "C++") that the non-indexed path matches. | `entity_graph_nav.rs:385-389`; `entity_reader.rs:156-162` vs `:324-330` | major (when that path is used) | H | V |
| F11 | Write-path lock contention. The usage flush holds a `std::Mutex` across N `read_usage` calls and one write transaction, and every search's `note_surfaced` blocks on it. Concept-graph `index_item` does a linear `find_edge` per pair under the write lock on **every ledger write**. A tantivy commit holds the writer mutex while `index_item` waits. | `memory.rs:2617-2649`, `:892-899`; `graph.rs:305-331`; `fulltext.rs:242` | medium | M | V |
| F12 | Telemetry pays the full cost of knowledge: an ONNX embed, an HNSW insert, BM25, and the concept graph, and it is Global-scoped into every candidate pool of `max(3k,20)`. This is the biggest lever for both CPU and memory, but any change to ranking must be pre-registered (2.7). | `memory.rs:831,854,866,494-499,1052,1124-1135` | medium (perf) / unmeasured (quality) | H (mechanism) | V |
| F13 | Lock poisoning can wedge the service. A panic while holding `graph.inner.write().unwrap()`, `fulltext.writer.lock().unwrap()` or the HNSW `inner.write().unwrap()` poisons the lock, after which every later write panics until a restart. One poison source is the dimension `assert` in `quantize` inside `insert`. | `graph.rs:298,305,350`; `fulltext.rs:242`; `hnsw_backend.rs:485-490` | medium | M | V/R |
| F14 | HNSW edge cases. (a) An empty store never closes the journal: it grows without bound and the phase stays `Building`. (b) The graph and data files of the cache are written in place, with no fsync and no generation token shared with `index.keys`, and on ENOSPC the old cache is deleted first. (c) Search over-fetches `k + |deleted|`: `ef` grows with tombstones, up to about 8 k at the 20 % rebuild threshold. | `memory.rs:636-668`, `hnsw_backend.rs:635-647`; `:390-429`; `:611-616` | minor/medium | H/M/H | V/R/V |
| F15 | `upsert_insight` is an unguarded read → `embed().await` → write: two concurrent upserts of one key lose a merge. | `memory.rs:2022-2087` | medium | H (mechanism) | V |
| F16 | Secrets. (a) The audit line logs `opts = ?core_opts`, and `LlmConfig` derives `Debug` with a plain `api_key`, so a request carrying `llm_config.api_key` writes the key to the journal. (b) The token comparison is `!=` under a comment that says "Constant-time comparison". (c) `--bearer-token` is visible in `ps`. | `routes/consolidate.rs:212`; `llm/mod.rs:53,65`; `auth.rs:50-51` | minor | H | V |
| F17 | `/v1/health` always says `"status":"ok"` and is unauthenticated, exposing paths and the item count. An MCP auth failure returns HTTP 200 with an `{"error":"unauthorized"}` string, and `initialize`/`tools/list` need no token. | `routes/health.rs`; `mcp/src/tools.rs` | minor | H | R |
| F18 | Prompt templates are filled with sequential `.replace()`, so a `{content_b}` inside item A's text receives item B's content. Content is embedded without fencing, and model verdicts drive archive and merge decisions. Conflict and merge prompts do not truncate their content. | `llm/prompts.rs:40-43` | minor | H | V |
| F19 | Graph-read performance. `graph_lane_after_ctx` builds a `BTreeMap` over every entity on each request. Hop-1 candidates are not capped and cost one redb `get_item` each **before** the rank and truncate. `context_for_query_indexed` clones every matched entity before keeping 12. The snapshot holds entities and relations twice. | `graph_retrieval.rs:503-504`; `memory.rs:~1644-1648`; `entity_reader.rs:210-237`; `entity_snapshot.rs:71-80` | medium (perf) | M | R |
| F20 | A no-op `POST /v1/code/:repo/facts` (116–151 ms) still scans all of `CODE_FILES`, decodes the JSON, clones every file's facts and rebuilds the whole repo graph. | `code_index.rs:278-318`; `redb_store.rs:~1781` | minor (perf) | M | R |
| F21 | Consolidation is O(n²) per topic (Jaccard, cosine and conflict pairs), and telemetry is not filtered out. `retrieve_for_topic` and `retrieve_by_tag` decode every matching item and then truncate. | `consolidate.rs:1318-1458,1501-1621`; `conflict.rs`; `memory.rs:988-1027` | minor/medium (perf) | M | V/R |
| F22 | Concept graph: `remove_item` is not the inverse of `index_item` (insert skips retired hubs; remove does not), so the incremental graph drifts from a rebuild. `retire_hubs` is never called. | `graph.rs:319-331` vs `:373-383`; `:660` | minor | H | V |
| F23 | MCP and REST drift. MCP maps any unknown `scope` string to `Topic`. MCP `retrieve_by_tag` applies no topic visibility. MCP `graph_lane` ignores the `entity_graph_enabled` flag. The REST consolidate DTO is a hand copy of 40 fields. | `mcp/src/tools.rs`; `routes/consolidate.rs:24-80` | minor | H | R |
| F24 | Dead or stale code (Q3, see 2.4). | — | nit/minor | H | V |
| F25 | Gate blindness (Q4, see 2.5). | `xtask/src/*` | major (as a class) | H | V/R |

## 2.2 Detail on the top ten

**F01 — unauthenticated destructive surface (blocker until disproven).**
- Facts:
  - `bearer_auth` passes every request when `state.bearer_token` is `None` (`auth.rs:35-37`).
  - The versioned unit sets `AGENT_MEMORY_BIND_ADDR=0.0.0.0` and has no token line.
  - None of `agent-memory-{pre,gate,ledger}.sh`, the canary, or the cron sends an `Authorization` header (grep is empty). If a token were set, every hook call would be getting 401.
  - `/mcp` checks the token only inside each tool, and `disable_allowed_hosts()` turns off rmcp's DNS-rebinding defence.
- Why it matters: the 43 534 → 42 211 drop is still unattributed (Q5). With no token, "who did it" is anyone on 10.10.10.0/24, or a web page through DNS rebinding.
- What reaches the service unauthenticated: `POST /v1/memory/consolidate` with `{"decay_floor":0.99,"evict_archived":true,"archive_grace_days":0}`, `DELETE /v1/memory/x/items/<any key>`, `DELETE /v1/code/<repo>`, and an `llm_config.base_url` pointing elsewhere, which sends memory text to an arbitrary host.
- Fix, in order:
  1. Hooks, cron and canary start sending `Authorization: Bearer $AMEM_TOKEN`. This is harmless while the server has no token.
  2. Set `AGENT_MEMORY_BEARER_TOKEN` in an environment file with mode 0600.
  3. Layer `bearer_auth` over the MCP router too, and delete the seven per-tool copies.
  4. Re-enable allowed hosts with the LAN names.
  5. Validate the consolidate options: `decay_floor` in [0,1), `archive_grace_days` finite and ≥ 1, and `llm_config` accepted from config only.
- Settle: on host, `systemctl --user show amem -p Environment | tr ' ' '\n' | grep -c BEARER`. A result of 0 confirms the blocker.

**F02 — `node_view` returns no neighbours for symbols with uppercase letters.**
- `node_view` computes `key = graph_key(&entity.name)`, which is the exact, case-preserving key for code nodes, then calls `neighbours(&key, …)`. That function begins with `let key = normalise(name)` and `normalise` calls `to_lowercase()` (`entity_graph.rs:162`).
- Code relations are stored under exact keys, so `demo-repo:src/x.rs::Store::open` never matches and the result is `neighbours: []`.
- This is the same defect class as F11 (closed 2026-12-15), on a code path that F11 did not reach.
- It is invisible to the F15 measurement: 0 of 27 sampled symbols have an uppercase letter.
- Fix: in `neighbours`, compare against `graph_key(name)` (one line), and add a test with `impl Widget { fn open() }` plus a caller, asserting at least one neighbour.
- Gate: re-run `scripts/archive/f15-callers-recall.py` with 10 or more `Type::method` symbols added. The bar is recall ≥ 0.95 on the uppercase subset.

**F03 — consolidation loses bodies.**
- (a) `apply_merge` stores `merged.merged_content` under the canonical key (`consolidate.rs:640`), and the pre-merge canonical body is not written anywhere. It then archives the absorbed key in a **second** transaction (`:643`).
- (b) At `:826`, `apply_merge(...).await.ok()` turns a failure of the second step into "synthesis failed". The canonical body has already been overwritten, and `merged_keys` is never pushed, so its vector and BM25 entries still describe the old text.
- (c) In `redb_store.rs:646-661`, archiving a key that is already in `ARCHIVE` overwrites it. C77 made this observable but kept the loss.
- Fix:
  - Archive a copy of the canonical item under `key@<archived_at>` before the overwrite.
  - Make `ARCHIVE` multi-version, with a suffix key, or refuse the overwrite.
  - Replace `.ok()` with a logged error, and push the canonical key once the first write has succeeded.
  - Keep a `consumed` set across plans.
  - Do a compare-and-swap on `metadata.timestamp` for every snapshot-based rewrite.
  - Cap decay archiving at a fraction of live items per run (for example 2 %), and abort with a report above that.
- Settle (a–c on live): count `C77: archive_item is replacing` in the journal, and `plans_merged > 0` in `consolidation-summary.log`. Each such night destroyed bodies.

**F04 — one GET can abort the process.**
- `search_with_type(&q, &topic, params.k.unwrap_or(10), …)` passes no cap. `retrieve_semantic` computes `over_fetch = (k*3).max(20)`.
- tantivy 0.22.1 `TopNComputer::new(top_n)` calls `Vec::with_capacity(top_n*2)`. HNSW search uses `ef = max(over_fetch, 64)` and allocates a heap of size `ef`.
- At `k = 10^8`, that is 6·10^8 tantivy slots. Allocation failure under overcommit calls `handle_alloc_error`, which aborts the whole process, not the request.
- Fix: clamp `k` to 1..=200 in every route and MCP tool, with a 400 above that, and clamp `max_visited` to `DEFAULT_MAX_VISITED`. Hooks use k = 6–10, so ranking does not change.
- Settle, on a store copy bound to 127.0.0.1: `curl '…/search?q=a&k=100000000'` while watching RSS and the exit status.

**F05 — rebuilds that drop writes.**
- (a) Recalibration (`memory.rs:2391-2403`) lists all keys, re-embeds about 42 k items (minutes), then calls `vector.rebuild`, which only then opens the journal. Every write in those minutes is missing from vector search until the next restart.
- (b) `maybe_rebuild` (`hnsw_backend.rs:906-928`) snapshots `quantized_embeddings` before `rebuild` opens the journal. It rebuilds from `cb.dequantize(...)`, which lowers recall. `save_cache` then hashes the lossy vectors, so the next boot's per-key hash check rejects the dump and runs the full rebuild.
- (c) `build_concept_graph` reads every item, and `rebuild_from_items` swaps `inner.graph/node_map/df/live_items` (`graph.rs:597-603`). Every `index_item`/`remove_item` made during the ~15 s is discarded, and it is the ledger that writes during that window.
- Fix:
  - Call `begin_rebuild()` before every snapshot.
  - Rebuild from `store.all_vectors()` (raw f32), not from the side map.
  - Do not dump from a runtime rebuild.
  - Give the concept graph the same journal-and-replay pattern.
- Gate: a `std::thread` test that inserts continuously during each rebuild, then asserts every key is present. Today `rebuild_races.rs` is single-threaded and hand-scripted (F25).

**F06 — BM25 attrition.**
- `axum::serve(listener, router).await?` has no `with_graceful_shutdown`, and there is no signal handler. SIGTERM's default action ends the process **without running `Drop`**, and `Drop` is the only final commit (`memory.rs:2740`).
- Each restart therefore drops up to 64 documents or 500 ms of tantivy writes, and the usage deltas. Boot never compares tantivy with `ITEMS` (`memory.rs:681` reindexes only when `reindex_required`).
- The lost documents stay out of BM25 permanently. Vector search still finds them, because their vectors are in redb.
- Separately, `fulltext.rs:213-216` stamps `INDEX_VERSION` inside `open_or_create`, before `new_with` repopulates, so a crash mid-reindex leaves an empty index marked current.
- Fix:
  - Handle SIGTERM and SIGINT with `with_graceful_shutdown`, then `memory.flush()`.
  - At boot, compare `searcher.num_docs()` with the live key count, and repopulate the difference in the background.
  - Stamp the version only after the reindex commit.
- Settle, on a copy: count tantivy documents against `list_all_keys().len()`. Any deficit confirms the attrition. Repeat after `kill -TERM` during a write burst.

**F07 — code index.**
- (a) `parse_rust` returns empty `FileFacts` on `syn::parse_file` error (`codeidx/lib.rs:164-167`), and `collect_updates` sends them. A file saved mid-edit loses every symbol and every inbound call edge, and since the sha matches, it stays empty until the file changes again.
- (b) `finish_index` inserts only keys that are new to a file (`code_index.rs:356-360`), so an edit that moves a symbol leaves `description = "… @ file:line"` stale forever.
- Fix:
  - The client skips files that fail to parse and keeps their previous facts, with a warning naming the file.
  - The delta also rewrites existing keys whose record differs.
  - Send and store only changed states.
  - Add a per-repo `tokio::Mutex` around apply.

**F08 — billing visibility.**
- `llm/mod.rs:403-406` returns `LlmClient(format!("HTTP {status}"))` without reading the body. The "payment past due — update your payment method" text never reaches a log or the operator.
- 429 is retried with 0.5, 1 and 2 s backoffs and no `Retry-After`. `calls_made` counts logical calls, so it can under-count billed requests by up to 8×.
- The drain caches each error and continues through the whole queue (`limit == 0` means all).
- Fix:
  - Read and log up to 512 bytes of the body.
  - On 402, 403, or a 429 whose body mentions quota, abort the batch with that text.
  - Honour `Retry-After`.
  - Require `--limit` for the drain.
  - Heartbeat the lease file and remove it on drop only if its nonce matches.

**F09 — CLI and the live store.**
- `#[arg(long, env = "AGENT_MEMORY_DATA_DIR")]` on `load`, `status`, `check`, `drain`, `index` and the new `import` means that a shell which has sourced the unit's environment targets the live store silently.
- While the service runs, the redb lock refuses the open. With it stopped, which is exactly when `import` is meant to run, `load`, `import` and `--purge` replace or delete data with no backup.
- `metrics --backfill` defaults its output to the live `metrics.jsonl` and truncates it.
- Fix:
  - Drop the `env` attribute from the maintenance subcommands.
  - Require `--i-know-this-is-the-live-store` when the path resolves to the serving data directory.
  - Make `import` and `load` take a checksummed copy first (KNOWLEDGE-PRESERVATION).
  - `--backfill` refuses an existing output file, or moves it to `.old-<ts>`.

**F10 — reader drift.**
- `scope_graph` builds `names` from `e.name` (the display name) and tests `names.contains(r.source)`, where `r.source` is a `graph_key`. For "Agent Memory" against `agent memory`, the relation is dropped.
- `token_set` splits on `/ : +`, while `query_terms` and `normalise` keep them, and only the non-indexed path has the `hay == needle` shortcut.
- Fix: build `names` from `graph_key(&e.name)`, and add `normalise(name)` itself to `EntityTokens.name`.
- Gate: a parity test, indexed against non-indexed, on a dump containing an uppercase name and a path-like name.

## 2.3 Optimizations (Q2), ranked by expected gain per unit of risk

| # | what | mechanism | expected gain | risk |
|---|---|---|---|---|
| O1 | **Keep telemetry out of the concept graph** (`is_telemetry_key` filter in `build_concept_graph`, `store_insight`, `upsert`, remove) | About 90 % of items are ledger rows. Their vocabulary probably dominates the 584 k nodes and 6.29 M edges. Every ledger write also takes the graph's write lock. | Estimated: graph RSS −50 to −80 % (of the ~250–370 MB the graph accounts for), rebuild 15 s → about 2–4 s, and the lock removed from the ledger path. **Measure first (M6).** | `/related` results change. It is not in search, so there is no search-ranking change, but re-run the 24-question evaluation. |
| O2 | **Usage flush outside the lock** (`mem::take` the map, do the I/O, merge back on error) | Search no longer waits behind a redb write transaction plus an fsync | Removes a contention source on search and the ledger p95. Measure with M4. | Low |
| O3 | **Clamp `k` and `max_visited`** | It removes F04. Smaller `TopDocs`/`ef` allocations when clients send a large k. | The tail at large k; it is a correctness fix | None (hooks use k ≤ 10) |
| O4 | **Graph-lane**: hold `by_key` in the snapshot (`HashMap<String,usize>`); pre-rank candidates on pure fields and hydrate only the top 3·k; select the top 12 by index before cloning in `context_for_query_indexed` | About 13 k `normalise` calls plus a `BTreeMap` per call, and N redb reads per call | Estimated −3 to −8 ms of graph-lane's 11–18 ms, and −1 to −3 ms of graph-context's 6–10 ms. Instrument per stage first. | Low, provided output parity is asserted on the gold set |
| O5 | **Code no-op short-circuit**: a per-repo digest of the sorted `(path, sha, extractor)` list; an empty update set with a matching digest returns before any decode | It skips the `CODE_FILES` scan, JSON decode and `build_graph` | 116–151 ms → about 5 ms for a warm remote index | Low |
| O6 | **Send and store only changed `CodeFileState`s** | One-file edits stop rewriting all 316 states | Proportional to repo size | Low |
| O7 | **Skip embedding and HNSW for telemetry** (BM25 and redb only) | ONNX inference plus an HNSW insert per tool call. Telemetry is about 95 % of the 39.8 k vectors. | Estimated ledger p50 −20 to −35 ms, HNSW RAM and rebuild time about −90 %, boot about −4 s | **This is a ranking change**: telemetry stops reaching vector results. It needs the M5 gate. |
| O8 | **Filter topic before the candidate cut**, or adaptive over-fetch | Global telemetry fills the 20–30 slots | A recall improvement for topic queries | A ranking change; M5 |
| O9 | `retrieve_for_topic` and `by_tag`: select the top-`limit` keys before fetching | It avoids decoding every item of a topic | Proportional to topic size | Low |
| O10 | Consolidation: precompute concept sets per item, skip telemetry, and band by size or use LSH for Jaccard | O(n²) per topic | Night run minutes → seconds (unmeasured) | Merge outcomes could change, so compare reports on a copy |

Not proposed: an engine swap (the analysis of 2026-12-15 stands), deterministic HNSW (Q4 decision), lexical expansion in search (failed G1–G3), concept-graph expansion in search (failed 7/24), and a full re-extraction of the corpus.

## 2.4 Dead and stale code (Q3)

| item | state | action |
|---|---|---|
| `graph_lane.rs` + `graph_lane_paired.rs` (1 779 LOC) | Reached only from examples and tests; they are the harness of the closed lane | Move behind an `eval` feature or into `examples/` |
| `vector/qdrant_backend.rs`, `VectorBackendKind::Qdrant` | `todo!()`; panics at boot if selected | Remove the variant, or mark it unimplemented in docs and the CLI. Correct CLAUDE.md. |
| `#![allow(dead_code)]` in `memory.rs:22`, `graph.rs:51`, `mcp/src/tools.rs:34` | Hides real dead code | Remove, then fix what clippy reports at the source |
| `ConceptGraph::retire_hubs`, `save`, `load`, `GraphSnapshot` | Tests only. `config.rs:87` says consolidation calls `retire_hubs`, and it does not. | Delete or wire. Fix the doc. |
| `mcp/src/config.rs::McpConfig` | Nothing constructs it | Delete |
| `core/src/client.rs` | No binary uses it; no timeout; unescaped URLs | Gate it as is, or delete. If kept: a timeout and `path_segments_mut`. |
| `RedbStore::upsert_insight`, `hard_delete_item`, `store_vector*` | No production callers; `upsert_insight`'s doc contradicts its behaviour | Delete |
| `eval.rs`, `grade_gate.rs`, `llm::repair_truncated_object` (~140 LOC, used only as a bool) | Examples only, or over-built | Feature-gate; replace the repair with a depth check |
| `code_index` `delete_items` of `code/<repo>/<path>` ITEMS rows | Vestigial since F7, and it deletes ITEMS rows without archiving them | Remove, after confirming 0 such keys live (M-list) |
| Stale docs: `lib.rs:10` ("skeleton"), `memory.rs:437`, `server/config.rs:372-379` (concept default), `tools.rs` header ("todo!()", "five tools"), `entity_graph_nav.rs:22` (missing doc), `deploy/*.retired-*` | Misleading | One docs pass |
| `graphify-out/` (2026-09-23) | Stale but mandated by CLAUDE.md | Run `graphify update .`, or drop the mandate |
| Examples `c48_*`, `c55_decompose`, `entity_spike`, `graph_df1_diag`, … | One-off probes. They keep otherwise-dead core functions "referenced" for the dead-code audit (F25). | Archive into `examples/_archive/`, or exclude them from the audit |

## 2.5 Test and gate blindness (Q4)

1. **Feature combinations that are never compiled.** Clippy and the second test run use `--workspace --all-features`, and the first test run is `--workspace`, with features unified through server and mcp. Never built:
   - core alone;
   - core `entity-graph` without `llm` (`test_task.rs:14` says it does not compile);
   - mcp `--no-default-features`;
   - server `--no-default-features` (claimed by OPS-021 but not gated);
   - `entity-graph` without `code-index`.
   Add per-package `cargo check` lines.
2. **No authentication test on any route family.** A grep for `401` or `UNAUTHORIZED` in `server/tests` finds only the health exemption. Dropping `bearer_auth` from `/v1/code/*` or `/v1/graph/*` would pass every test. The canary sends no token, so it breaks on the day F01 is fixed.
3. **`rebuild_races.rs` is single-threaded and hand-interleaved.** `deferred_boot.rs` issues no concurrent writes. There is no test of the recalibration or `maybe_rebuild` journal (F05), and none of the concept-graph rebuild racing writes.
4. **`heal_on_transient_storage_error.rs` injects no failure.** It calls `heal_public` by hand. ENOSPC on tantivy or the HNSW dump is never exercised, and that was the 2026-12-16 incident class.
5. **xtask unit tests copy the logic they claim to test**: `features.rs:186-195`, `canary.rs:318-325`, `test_task.rs:278-294`. Deleting `run_features` would leave them green.
6. **`features` judges the first binary it finds.** A stale debug `amem` passes, and the deployed binary is judged only if no debug build exists. **`canary`** never blocks on `git_hash != HEAD`.
7. **The dead-code audit walks `_tmp/`.** `crates/server/_tmp/.../lib.rs` is test output, and an unparsable `.rs` file there turns `ci` red. It is name-based (any `new`, `run` or `search` keeps all its namesakes alive), and the module-level `allow(dead_code)` blinds clippy.
8. **Measurements blind by sample.** The F15 sample has no uppercase symbols (F02). The `node_view` tests use lowercase names. The `scope_graph` tests use lowercase names (F10).
9. **Real-embedder gates are examples that never run.** `no_loss_gate`, `graph_lane_harm_gate` and `concept_graph_eval` are compiled by `--all-targets` but not executed. The one `#[ignore]` real-embedder test is never run.
10. **Anti-vacuity covers one lane.** `test_task.rs:82` counts `entity_reader::tests::` only. If `code_index` or the graph-lane surface binaries stopped running, nothing would notice.
11. **`gate` and `ci` disagree.** `gate` lacks dead-code. `ci` lacks features and canary. Neither runs `falsify`.

What would catch what the 546 tests miss:
- An auth matrix test (every route family plus `/mcp` `tools/call`, with no token or a wrong token, expecting 401).
- A concurrent rebuild stress test.
- A test asserting tantivy document count equals live items after a kill-and-restart.
- An uppercase-symbol `node_view` test.
- A consolidation test where two plans share a key, asserting `live_and_archived == 0` and no archive overwrite.
- A parse-failure test asserting a file keeps its previous facts.
- A `k = 10^7` request test expecting 400.
- Per-package feature checks.

## 2.6 Design-level proposals

1. **One write-lane policy for telemetry.** Define once, in core, `ItemClass::{Knowledge, Telemetry}` from `is_telemetry_key`. Each subsystem declares whether it takes telemetry: redb yes, BM25 yes, HNSW (decided by M5), concept graph no, entity extraction no, consolidation no. Today the rule lives in two call sites (`maintenance.rs:122`, `entity_graph_nav.rs:52`) and every other subsystem treats telemetry as knowledge.
2. **One rebuild protocol for every derived index.** `begin_rebuild()` (journal opens) → snapshot → build → swap → replay, used by HNSW at boot, the HNSW runtime rebuild, recalibration and the concept graph. Pair it with **boot reconciliation** of every derived index against `ITEMS` by count (HNSW, tantivy, concept graph), and a `derived_drift` field in `/health`.
3. **An archive that is never overwritten.** `ARCHIVE` keyed by `key@archived_at`, so each archive is a new version. Eviction removes only versions past the grace period. Merges archive the canonical item's previous body.
4. **Auth by construction.** One middleware over REST and MCP. The server refuses to start on a non-loopback address without a token unless `--insecure-no-auth` is passed.
5. **A shared input-validation module** used by both REST and MCP (k, hops, max_visited, scope parsing, importance, key and topic length), which also ends the drift in F23.

## 2.7 Measurement plan (pre-registered thresholds)

| id | question | how (never on the live store) | threshold, set before running |
|---|---|---|---|
| M1 | Is auth off in production? | host: `systemctl --user show amem -p Environment \| tr ' ' '\n' \| grep -c BEARER` | 0 → F01 is a blocker; ship the auth rollout first |
| M2 | Who removed 1 323 items? | host: `crontab -l \| grep -i consol`; `tail -n 20 ~/.local/state/amem/consolidation-summary.log`; `journalctl --user -u amem --since '2026-12-16 05:30' --until '11:40' \| grep -E 'archive\|C77\|consolidat'` | A summary line in the window with `archived ≈ 1 323` → cron or consolidation. Nothing → an external or MCP caller, which raises F01's urgency. |
| M3 | Does a large `k` kill the process? (F04) | A copy on 127.0.0.1: `?k=100000000`, sampling RSS every 100 ms | RSS > 2× baseline, or the process exits → confirmed |
| M4 | What is in the 11 ↔ 44 ms ledger write? (F11) | Per-stage timers in `store_insight`: embed, redb, hnsw, fulltext lock wait, graph lock wait, plus usage-flush duration and lock wait. 200 ledger POSTs with and without the concept graph. | Any stage with p95 > 5 ms is named as the cause. Concept graph on vs off differing by > 10 ms p50 → O1 before anything else. |
| M5 | Does keeping telemetry out of the candidate pool help retrieval? (O7, O8) | The 24-question gold set, k = 10: current `retrieve_semantic` against telemetry-excluded candidates; also the telemetry share of the top 30 | Adopt only if hits ≥ 15/24, lost ≤ 1, and gained ≥ lost. Otherwise keep the vectors and change only the write cost. |
| M6 | Concept graph without telemetry (O1) | Rebuild on a copy: nodes, edges, elapsed time, RSS before and after; re-run `concept_graph_eval` | Adopt if RSS falls ≥ 30 % and related hits do not fall below 7/24 |
| M7 | F02 on real data | A local index of demo-repo: `amem graph node 'demo-repo:<file>::<Type>::<method>' --json \| jq '.neighbours\|length'` | 0 while `calls` rows exist → confirmed. After the fix, F15 with 10 or more uppercase symbols must reach ≥ 0.95. |
| M8 | BM25 attrition (F06) | A copy: tantivy `num_docs` against the live key count; then `kill -TERM` during a 200-write burst, restart, and repeat | Any deficit → confirmed |
| M9 | Consolidation loss on live (F03) | `journalctl --user -u amem \| grep -c 'C77: archive_item is replacing'`; `grep -c 'plans_merged=[1-9]' consolidation-summary*` | > 0 → bodies have been lost. Fix before the next `synthesise` night. |
| M10 | Tombstone pressure (F14c) | Log `deleted.len()` and search p50 after a consolidation | Search p50 rising > 2 ms with tombstones → cap `ef` |

## 2.8 Risks, ordering traps, and what not to do

- **Auth rollout order.** The Hermes gate hook blocks tool calls when amem fails (OPS-005). Setting the token before the hooks send it turns every tool call into a 401, which the gate reads as an outage.
  - Order: hooks, cron and canary send the header first (a no-op today), then set the token, then restart.
  - Verify with one hook firing whose log shows `graph=…`.
- **Every fix to a derived index changes what search returns:** BM25 reconciliation adds documents, and keeping telemetry out removes candidates. Ship F06 (restores missing documents, a correctness fix) separately from O7 and O8 (ranking), and gate the latter with M5.
- **Do not "fix" F03 by deleting the C77 warning or the archive-overwrite counter.** They are the only evidence of loss.
- **Do not run `amem entity-graph import` or `load` against the live data directory** until F09's backup step exists. The uncommitted `import` is designed to be run that way.
- **Do not run `amem metrics --backfill` without an explicit `--log`** pointing somewhere other than the live file.
- **Do not re-propose** any of these without a new mechanism and a new measurement: lexical or concept-graph expansion in search, deterministic HNSW, an engine swap, or a full re-extraction.
- **Do not loosen a check:**
  - The F02 fix must add uppercase symbols to the F15 sample, not drop symbols from it.
  - The auth tests must assert 401, not "not 200".
- **Concurrency of sessions:** another session is editing `maintenance.rs` and `config.rs` (W1). Rebase any change to those files on its commit.

---

# PART 3 — IMPACT PROOF

## 3.1 What you can observe today

Read-only commands, each about one minute:

```sh
# F01: is the API open? (a read-only route, no header)
curl -s -o /dev/null -w '%{http_code}\n' 'http://192.0.2.10:7420/v1/memory/x/catalog'   # 200 = open
# F02: a method node shows no neighbours
amem graph node 'demo-repo:<file>::<Type>::<method>' --base-url http://192.0.2.10:7420 --json | jq '.neighbours|length'
# F03: knowledge already overwritten in ARCHIVE
ssh user@host "journalctl --user -u amem | grep -c 'C77: archive_item is replacing'"
# Coverage and size
curl -s http://192.0.2.10:7420/v1/graph/stats | jq '{knowledge_items,telemetry_items,knowledge_coverage}'
```

## 3.2 The daily loop

- **Morning, about 2 minutes:**
  - `/v1/health`: phase `ready`, and the git hash equals the deployed commit.
  - `/v1/graph/stats`: `live_items` against yesterday. A drop with no audit line means F01.
  - The last line of `consolidation-summary.log`: `archived`, `merged`, `llm_calls`.
  - The C77 count: any increase means a body was lost.
- **After each deploy:** the canary, with the token once F01 is fixed. The hook log shows `graph=Ne/Mr`.
- **Weekly:** M8 (tantivy count against items), and M10 if a tombstone rebuild was triggered.

## 3.3 Metrics readable in under a minute

| metric | where it comes from |
|---|---|
| `live_items` day-over-day delta | `/v1/graph/stats` |
| `knowledge_coverage` | `/v1/graph/stats` |
| C77 count | journal |
| `archived` / `merged` / `llm_calls` per night | `consolidation-summary.log` |
| hook ledger write p95 | hook log |
| `vector_index.phase` | `/v1/health` |
| derived drift | once proposal 2.6-2 exists: tantivy docs, HNSW points and concept items against `live_items` |

## 3.4 The fastest demonstrable win

**F02.**
- One line in `entity_reader::neighbours`, plus one test.
- Before the fix, `amem graph node '<repo>:<file>::<Type>::<method>'` shows `neighbours: 0`. After the deploy it shows N callers and callees.
- Visible in a single command, it changes no search ranking, and it turns "what touches `Store::open`?" from a silent empty answer into a real one, for every method and type in the code graph.

---

# END

## Ranked proposals (Q7, the minimum ordered set)

| # | change | cost | risk / blast radius | gate |
|---|---|---|---|---|
| 0 | **Measure M1 and M2** (read-only, on host) | 2 min | none | — |
| 1 | **Auth rollout (F01)**: hooks, cron and canary send the header → token set → one middleware over MCP → allowed hosts → consolidate options validated | S | High if mis-ordered (gate hook outage); otherwise low | A new server test: every route family plus `/mcp` `tools/call` returns 401 without a token; canary green with the token; hook p95 unchanged |
| 2 | **Input clamps (F04)**: `k` 1..=200, `max_visited` ≤ default, consolidate numeric ranges | XS | None (hooks use k ≤ 10) | Tests: `k=10^7` → 400; the gold-set ranking is byte-identical for k = 10 |
| 3 | **F02 one-line fix**, plus an uppercase-symbol test, plus an extended F15 sample | XS | None for search | F15 including uppercase symbols ≥ 0.95; `cargo xtask gate` |
| 4 | **Consolidation never destroys (F03)**: archive the canonical body before a merge, multi-version ARCHIVE, no `.ok()`, a consumed-key set, a CAS on rewrites, a decay archive cap | M | Medium (touches the archive format: migration-safe reader) | Two plans sharing a key → `live_and_archived == 0` and the archive version count goes up; the C77 counter stays at 0 on a nightly run against a copy |
| 5 | **Derived-index integrity (F05, F06)**: `begin_rebuild` before every snapshot, raw-vector runtime rebuild, a concept-graph journal, graceful shutdown with flush, boot reconciliation of tantivy against items, version stamped after reindex | M | Medium (adds BM25 documents back: correctness, not ranking policy) | A concurrent stress test per rebuild; M8 deficit = 0 after kill and restart |
| 6 | **Code index (F07) plus billing (F08) plus CLI guards (F09)** | S–M | Low | A parse-failure test keeps facts; an edit rewrites the description; an LLM 403 body appears in the error; `--backfill` refuses an existing output; `import` writes a backup first |
| 7 | **Performance, measure first**: M4 → O2 (usage flush), O1 (concept graph minus telemetry, M6), O4 (graph-lane), O5 (code no-op) | S each | Low | The thresholds in 2.7 |
| 8 | **Ranking-affecting telemetry policy (O7, O8)**, only if M5 passes | M | Ranking | M5 |
| 9 | **Gate repair (F25)**: per-package feature checks, the auth matrix, threaded race tests, failure injection, xtask tests that call the real function, `_tmp` excluded from the dead-code audit, module-level `allow(dead_code)` removed | M | None | `cargo xtask falsify` proves each new check can go red |

## Single next action, its cost and its gate

**Run M1 and M2 on host.** It takes two read-only commands (about 2 minutes, no token cost):

```sh
ssh user@host "systemctl --user show amem -p Environment | tr ' ' '\n' | grep -c BEARER; crontab -l | grep -i consol; tail -n 5 ~/.local/state/amem/consolidation-summary.log"
```

- **Gate:** if the BEARER count is `0`, proposal 1 (the auth rollout) becomes the next spec, in the order given in 2.8, and its exit criterion is the 401-matrix test plus a green canary carrying the token.
- If the count is `1`, F01 drops to minor (the per-tool MCP auth and the 200-on-unauthorized remain), and the next spec is proposals 2 and 3 together, as one small change gated by `cargo xtask gate` plus the extended F15 replay.
