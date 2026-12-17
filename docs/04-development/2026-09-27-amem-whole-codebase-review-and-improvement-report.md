> **Status: review (dated record).** Kept for provenance; it describes the state at its own date, not the current system — see `docs/INDEX.md` for the catalogue and `HANDOFF.md` for current state.

<!-- Filed 2026-09-28T02:34:24Z from an Opus plan-mode analysis run.
     Produced by: Claude Code + claude-opus-5-5, plan mode, READ-ONLY (no project writes).
     Brief: /projects/_tmp/amem-research/brief-opus-improvement-report.md
     Inventory the report was measured against: /projects/_tmp/amem-research/codebase-inventory.txt
     Repo HEAD at analysis time: ad54c97 (tree: 0 changed paths)
     Run: session 16274936-287a-4026-b676-77a409989daa, stop_reason end_turn, turns 51, cost $10.300295500000006

     STATUS: NOT a spec and NOT a plan of record. Nothing in this document is authorised work.
     Every proposal needs its own pre-registered gate before implementation, and any idea previously
     closed by a measurement stays closed until a NEW measurement reopens it.

     Anything marked "asserted-from-memory" is NOT verified — treat it as a lead, not a fact. -->

# amem — Detailed Improvement Report (analysis only)

*Author: Claude (Opus 5.5), orchestrating three read-only Sonnet explorers · 2026-09-28 · repo `/projects/amem` @ `ad54c97` (branch `experiment/auto-20260804-230002`) · production `0.1.0+deb7dd4`, `live_items 1224` (read from `GET /v1/health` at report time).*

**Method.** I read the code and the docs, and three read-only explorers each covered one slice: core, server/mcp/xtask/deploy/tests/examples, and docs/specs/register. I verified every load-bearing claim myself: the Hermes hooks on this host (`~/.hermes/hooks/*`), Hermes' transcript DB (`~/.hermes/state.db`, opened `mode=ro`), the host logs (`ssh user@host`, logs only), and the live service. I used **side-effect-free GETs only** (`/v1/health`, `/v1/memory/<topic>/catalog`). I did **not** call `search` or `graph-context` against production, because both write USAGE counters (`memory.rs:806-810`). Nothing in the repo was changed.

**Verification tags:** **[V]** = verified by me at the cited line or command. **[A]** = taken from an explorer report or a doc and not re-checked. **[H]** = a hypothesis, stated as one.

---

## Table of contents

- [Executive summary](#executive-summary)
- [Premises in the brief that are wrong](#premises-in-the-brief-that-are-wrong)
- **Part 1 — Dossier**
  - 1.1 Architecture diagram and end-to-end data flow
  - 1.2 Data model: redb, table by table
  - 1.3 Write path
  - 1.4 Consolidation
  - 1.5 Condense and synthesis (**Q1**)
  - 1.6 Decay and retention
  - 1.7 Retrieval
  - 1.8 Derived indexes
  - 1.9 Client surfaces (REST, CLI, MCP, and the Hermes hooks)
  - 1.10 Operations
  - 1.11 Tests and examples as the measurement surface
  - 1.12 Coverage table: every file
- **Part 2 — Findings and proposals**
  - 2.1 Ranked findings
  - 2.2 Q2: the right role for graph context (includes the G5 forensics)
  - 2.3 Q3: ranking the sources of everyday utility
  - 2.4 Q4: the metric for "amem improved our conversation"
  - 2.5 Q5: freshness of derived indexes under the exclusive lock
  - 2.6 Q6: what to retire
  - 2.7 Detailed proposals (design level)
  - 2.8 Measurement plan with pre-registered thresholds
  - 2.9 Risks and ordering traps
  - 2.10 What NOT to do
  - 2.11 Decisions needed from the user
- **Part 3 — The everyday-life proof**
  - 3.1 What you can observe today (commands)
  - 3.2 The daily loop: what works and what breaks
  - 3.3 Visible daily metrics
  - 3.4 The fastest demonstrable win
  - 3.5 What "improved" means for assistant work and for implementation work
- **Q7 and the close-out:** ranked proposals, the single next action, its cost and its gate
- NOT COVERED

---

## Executive summary

**The state in one page.** amem is a mature, heavily gated, single-binary Rust memory service. The code is sound: gates are at zero, 448 tests pass, the no-loss gate passes, the concurrency tests pass, and the deploy verifies itself through `/v1/health`. The weak point is the path between the store and the model, not the store. That path is the only thing that decides whether amem improves a day of work. Measured today, it is starved, it is scoped too narrowly, it is diluted by bookkeeping, and the nightly job that keeps it clean has been failing silently for two nights. The entity-graph lane now takes most of the injected budget, on the strength of a measurement (G5) that was taken on a different configuration from the one production serves.

**The 8 findings that matter, ranked by effect on everyday utility**

| # | Finding | Evidence | Effort |
|---|---|---|---|
| F1 | **Nightly consolidation has failed silently two nights in a row.** 2026-09-26 and 2026-09-27 each returned `HTTP 500` about 2 minutes into the run, with `synthesise:true`. The server does not log API errors, the cron script **deletes the error body**, the health checker writes "ERROR" to a file nobody reads, and the metrics series records `null`. The next run is 2026-09-28 05:00 UTC and will most likely fail again. | host `consolidation-summary.log{,.1.gz}`; `consolidate-health.log`; `crates/server/src/error.rs:47-62` (no `tracing`); `deploy/cron/amem-consolidate-cron.sh:111-116` (`rm -f "$part"`) [V] | S to make visible, M to root-cause |
| F2 | **The model receives headlines, not memories.** The hook injects **k=3 items at 140 chars of content each**, plus a graph block of up to 1600 chars. At the measured 2044–2634 chars per call, the graph block is **about 70% of what the model sees**. Retrieval itself is good: gold was in the top 5 on 36/40 questions in G5. The injection throws that content away. | `~/.hermes/hooks/agent-memory-pre.sh` (`k=3`, `(.content // "")[0:140]`, `GRAPH_CHARS=1600`); `~/.hermes/state/amem-access.log` [V] | S (hook only, outside the repo) |
| F3 | **Automatic recall can reach only 41% of the store.** The hook always queries topic `workspace`, which sees **503 of 1224** live items (308 global + 195 workspace-scoped). Knowledge filed under `claude-pi-delegation` (97 own items), `pii` (43), `pidag`, `hermes-host-optimization` and others never reaches automatic recall. | Live catalog counts per topic; topic filter at `memory.rs:776-790` [V] | S/M |
| F4 | **Hermes' own hooks fill the store with global-scope bookkeeping that competes with knowledge.** The per-tool-call ledger (`importance 0.3`), the gate's `TASK START` records (`0.5`) and the session-end heartbeat (`0.6`) are all written with `scope: global`. The `TASK START` record contains **the user's own query terms**, so it lexically matches the next similar query. In the hook-visible pool, 74/503 items (15%) are `workspace/activity*`. On 2026-09-25, **95 of the 98** keys consolidation merged were `workspace/activity`. | `agent-memory-{gate,ledger,write}.sh`; catalog; host `consolidation.log.1.gz` [V] | S (hook) + a decision |
| F5 | **G5 does not describe what production serves, and its "sharpest evidence" is weaker than recorded.** (a) G5 measured 5 items at ~1200 chars plus ~12k graph chars; production serves 3×140 chars plus ≤1.6k. (b) Only **one** of the two −6.0 losses is in the CLEAN gate population. (c) q31's −6 comes from **item truncation**, not from the graph misleading the model: the answer lay past the cut in both arms. The graph arm said so; the base arm guessed. (d) The judge shows a strong **second-slot bias**: 10 of 13 decisive calls went to slot B. Graph won 6–0 when shown second and went 2–2 when shown first. Both CLEAN losses happened with the graph shown first. (e) 9 of 40 gold items are amem's own conflict-plan bookkeeping. | `/projects/_tmp/eg/{g5-inputs,scores}.jsonl`, `grade-logs/q031-judge.prompt.txt`, `orchestrator-grade-run2.txt` [V] | S to re-judge |
| F6 | **The repo cannot reproduce production, so a routine deploy would silently remove the graph context.** Production was built `--features entity-graph,llm`, but `deploy/deploy-amem.sh:18` builds default features. The live unit sets `AGENT_MEMORY_ENTITY_GRAPH=true`; the repo's `deploy/systemd/amem.service` does not. `HANDOFF.md:6-8` and `docs/INDEX.md:13` still say the lane is OFF. The hook fails open, so the only symptom of the lane disappearing would be `graph=0e/0r` in a log. | `deploy/deploy-amem.sh:18`; `systemctl --user cat amem.service` on host vs. the repo unit; `DEPLOY-ENTITY-GRAPH-LANE-2026-09-27.md:20` [V] | S |
| F7 | **The retention signal is degenerate.** USAGE *is* read, both in ranking decay and in archival (`memory.rs:758-797`, `consolidate.rs` Step 3). But the strong signal, `read` (weight 1.0), is recorded only by `GET /items/*key` (`memory.rs:866`), which no Hermes path calls; no MCP tool calls it either. The only live signal is `surfaced` (weight 0.2), which the hook's own top-3 generates on every model call. That is a self-reinforcing loop over whatever the hook already retrieves, bookkeeping included. `importance` never enters the ranking score (`memory.rs:800`: `final = rrf * decay`), and 467/503 visible items sit at ≥0.8 (329 at 0.8, 132 at 0.9, 6 at 1.0), so it carries no information anyway. | [V] | M |
| F8 | **Knowledge-loss paths are still open in production.** C77 (archive body overwrite) fired **3 times** in the live journal. C75 means archived items stay in the BM25 index: ~956+ ghost documents (the archive census) next to ~1224 live ones, all competing for the 20-slot over-fetch. | `journalctl --user -u amem` on host (`C77: archive_item is replacing…`, count 3); `memory.rs:705`; register C75/C77 [V]/[A] | M + decision |

**The single most valuable change** is to make the injected block carry content (F2), point it at the right pool (F3/F4), and measure that with a harness built on real Hermes turns (§2.4). This is mostly a hook change, outside the repo, with no ranking change. **Before that, restore the nightly job (F1)**: the store degrades every night it does not run, and the evidence of why it fails is being thrown away.

## Premises in the brief that are wrong

Each of these was verified; they are corrections, not disagreements.

1. **"Production is healthy."** Consolidation has returned HTTP 500 on the last two nights (F1). The health watcher recorded `ERROR: summary line has no recognizable counters` on both mornings, and nothing surfaced it.
2. **"The two −6.0 losses are the sharpest evidence."** In the CLEAN population (the gate population) the losses are **q3 (−3)** and **q31 (−6)**. **q37 (−6) is confounded**: its gold item was not retrieved (`gold_rank None`) and it is excluded from the +0.44 (`orchestrator-grade-run2.txt`, "confounded: not CLEAN"). q31's loss is a truncation and judging artefact (§2.2).
3. **"The +0.44 describes what is injected."** It does not. G5's arms averaged **5,884 chars (base) and 17,960 chars (graph)** per question. Production injects about 600 chars of item content and up to about 1,930 chars of graph. The number printed in every injected header describes an unmeasured configuration.
4. **"The hook is the only thing that puts memory in front of a model."** It is the only *injection*. But three more Hermes hooks talk to amem on every task: a fail-closed `pre_tool_call` gate (queries k=5 and writes a `TASK START` item), a `post_tool_call` ledger (one item **per tool call**), and an `on_session_end` heartbeat writer. The model can also call MCP `search_memory` (0–27 calls/day) and `store_insight` (7–54/day) (`state.db`, below).
5. **"The session-end hook stores what was done."** The live-store rule item `hermes/rules/amem-per-interaction-ledger-2026-09-19` says `agent-memory-write.sh` was "UPGRADED … now saves the SUBSTANCE (final_response, 2500 chars)". The file on disk (mtime 2026-09-19 14:25) writes a **metadata heartbeat only**: `"[${STATUS}] task=… turn=… model=… platform=… exit=… at …"`. Either the upgrade lives somewhere else or the rule item over-claims. **[H]** It needs a check before anyone relies on session summaries existing.
6. **"S6 = synthesis writing proposals."** Synthesis writes **items directly** (`type:synthesis`, `importance 0.6`, `cites:` tags) through `store_insight`; there is no proposal object. It **has run in production**: 5 items written 2026-09-25T05:03Z (4 visible in `workspace`, 1 in `claude-pi-delegation`).
7. **"Hook latency is ~0.09 s/call"** (`HERMES-GRAPH-CONTEXT-HOOK.md:39-46`). The hook's own access log shows **1023, 1069 and 1129 ms** on 3 of 4 recorded accesses (159 ms on the other). That is roughly 10× the documented figure, added to every model call. **[V]**
8. **"USAGE counters: are they read by anything?"** Yes. They are read at ranking time (`memory.rs:758`, `search::decay_inputs`) and at archival time (`consolidate.rs` Step 3). The defect is *which* signals reach USAGE (F7), not whether USAGE is read.
9. **"C116 is open about feature combinations."** C116 is about a `fnv1a_hex` dead-code warning that appears only in the `fastembed-onnx` build (`consolidate.rs:35`). The feature-matrix gap is real but broader (§2.6).
10. **Hook comment "the backend runs a raw full-text (SQLite FTS5) MATCH"** (`agent-memory-pre.sh`) is stale. The backend is tantivy with `parse_query_lenient` (`fulltext.rs:394-408`, C55). The sanitizer is harmless but was built on that wrong premise.

---

# PART 1 — DOSSIER

## 1.1 Architecture and end-to-end data flow

```
                 ┌──────────────────────── Hermes host ("hermes") ─────────────────────────┐
  user turn ───► │ pre_llm_call  agent-memory-pre.sh ── GET /workspace/search?k=3 ─┐         │
                 │   (every model call; 3 items × 140 chars)                      │         │
                 │                     └── GET /workspace/graph-context?k=6 ──────┤         │
                 │   inject {"context": ≤4000 chars} ◄────────────────────────────┘         │
                 │ pre_tool_call agent-memory-gate.sh (FAIL-CLOSED) ─ GET search k=5,        │
                 │                                   POST /workspace/insights "TASK START"   │
                 │ post_tool_call agent-memory-ledger.sh ─ POST insights (1 per tool call)   │
                 │ on_session_end agent-memory-write.sh ─ POST insights (heartbeat)          │
                 │ model tools: MCP /mcp → store_insight / search_memory / upsert / …        │
                 └────────────────────────────────┬─────────────────────────────────────────┘
                                                  │ HTTP 192.0.2.10:7420
┌──────────────────────────── host: amem.service (one binary `amem`, one store) ───────────────────────┐
│ axum Router (crates/server/src/routes/mod.rs:65-119) ── bearer auth (except /v1/health)             │
│   REST /v1/memory/:topic/{insights,search,catalog,upsert,tag/:tag,items/*key,graph-context}         │
│   POST /v1/memory/consolidate          MCP /mcp (rmcp, stateless Streamable HTTP, 7 tools)          │
│                         │                                                                            │
│                  AgentMemory (crates/core/src/memory.rs)                                             │
│   write: embed(fastembed 384d) → redb txn (ITEMS+VECTORS+indexes, 1 fsync) → HNSW insert             │
│          → tantivy buffer (commit ≤64 docs / 500 ms) → [ConceptGraph if enabled: OFF in prod]        │
│   read:  vector top-max(3k,20) ║ BM25(lenient) top-max(3k,20) → RRF(k=60) → topic filter             │
│          → × decay(kind half-life, USAGE, floor) → top-k → USAGE.surfaced += 1                       │
│   graph-context: entity_reader over ENTITY/RELATION tables (snapshot, loaded offline)                │
│   consolidate: lint → merge(Jaccard, cosine) → conflict scan → LLM validate → plans/hold inbox       │
│                → rescore → infer_types → decay-archive → [evict+condense: OFF] → synthesis → rebuild │
│ Storage: ~/.local/share/amem/data/rest/{agent-memory.redb, fulltext/, llm-config.json}               │
└───────────────┬────────────────────────────────────────────────────────────────────────────────────┘
                │ systemd --user timers (UTC): 05:00 consolidate · 05:30 backup · 05:45 no-loss gate (copy)
                │                               07:00 consolidate-health · 08:05 metrics --append
                ▼
   ~/.local/state/amem/{consolidation-summary.log, consolidation.log.N.gz, metrics.jsonl, …}
   Offline (this workstation): entity extraction via Claude Code → entity-cache.jsonl →
   stop amem → `amem entity-graph load` → start amem   (the exclusive redb lock forces the window)
```

## 1.2 Data model: redb schema, table by table

Defined in `crates/core/src/store/schema.rs` (13 tables); implemented in `store/redb_store.rs`. [A, spot-checked V]

| Table | Key → value | Written by | Read by | Read in production? |
|---|---|---|---|---|
| `ITEMS` | key → `MemoryItem` (bincode) | `store_item_with_vector` `redb_store.rs:271`, `upsert_insight` `:931` | `get_item` `:332`, `get_items_batch` `:356` | **Yes**: every search, catalog, consolidate |
| `VECTORS` | key → f32 bytes | `store_vector` / `store_item_with_vector` `:268,560` | `all_vectors` `:602` (HNSW rebuild at startup) | Yes, at startup |
| `PENDING_VECTORS` | key → Vec<f32> (pre-calibration) | writes before the codebook fit | drained by the codebook fit in `hnsw_backend.rs` | Indirectly |
| `ARCHIVE` | key → `{item, archived_at}` | `archive_item` `:373/388` (**`insert` overwrites: C77**) | `get_archived` `:687`, `list_archived_older_than` `:739`, `archive_census` `:786` | Only by eviction (OFF) and census probes. **No retrieval path reads it (C75/C78)** |
| `TOPIC_INDEX` (multimap) | topic → key | store/archive `:272,391` | `list_by_topic` `:470` | Yes (catalog) |
| `GLOBAL_KEYS` | key → () | `:273,392` | `list_global` `:494` | Yes |
| `SHARED_INDEX` (multimap) | topic → key | `:274,393` | `list_shared_with` `:507` | Yes |
| `TAG_INDEX` (multimap) | tag → key | `:275,394` | `list_by_tag` `:482` | Yes (`/tag/:tag`, `retrieve_by_tag`) |
| `META` | fixed keys → blob | codebook persistence, schema version | startup load | Yes |
| **`USAGE`** | key → `UsageRecord{surfaced, read, last_*}` | `write_usage_batch` `:667` via `flush_usage_deltas` `memory.rs:1888` | `read_usage_batch` `memory.rs:758` (ranking); consolidate Step 3 (archival) | **Yes, twice.** Fed almost only by `surfaced` (F7) |
| `ENTITY` | normalised name → `EntityRecord` | `replace_entity_graph` `:1135` (cfg `entity-graph`) | `entity_reader` via `expand_entity_graph` `:1273-1391`; `entity_graph_status` | **Yes, in production**, because prod was built with `entity-graph`. Explorer A's "compiled out" applies only to `deploy-amem.sh`'s build (F6) |
| `RELATION` | edge id → `RelationRecord` | same | same | Same |
| `ENTITY_BY_ITEM` (multimap) | item key → entity key | same | coverage and expansion | Same |
| `RELATION_BY_ENTITY` (multimap) | entity → relation ids | same | expansion | Same |

There is no separate condensation, tombstone or proposal table. Condensations are `ITEMS` rows under `condensed/<key>` (`condense.rs:58`). Synthesis outputs are `ITEMS` rows under `synthesis/<topic>/d<N>/<concept>`. Withheld conflict plans are `ITEMS` rows in topic **`amem-hold`**, and there are **249** of them: the `amem-hold` catalog lists 557 entries = 308 global + 249 own [V]. That is 20% of the store, generated by consolidation and never reviewed (no reader outside `integration_inbox.rs` and the catalog).

## 1.3 Write path (`POST /insights`, `/upsert`, MCP `store_insight` / `upsert_insight`)

1. The route builds `Metadata` and injects a `type:*` tag (`routes/insights.rs`, `mcp/tools.rs`).
2. `AgentMemory::store_insight` (`memory.rs:481-528`) runs the embedder (fastembed ONNX, 384-d, `embedder.rs`), then **one** `block_in_place`: `store.store_item_with_vector` writes ITEMS, VECTORS and the topic/global/shared/tag indexes in one redb transaction, which is the one durable fsync.
3. `vector.insert` updates the HNSW index in memory, best-effort (int8 quantisation `quantize.rs` once the codebook is calibrated).
4. `fulltext.index_item` adds a tantivy document to a buffer. The document is **not committed yet**.
5. `graph.index_item` runs only if `concept_graph_enabled`. The code default is `true` (`server/src/config.rs:246-252`); production sets `AGENT_MEMORY_CONCEPT_GRAPH=false`.
6. The write bumps `pending_docs` and notifies the commit task. Tantivy commits at **64 docs or 500 ms**, whichever comes first (`memory.rs:41-45`, `spawn_commit_task` `:1930`). `flush()` (`:601-632`) forces a commit plus a reader reload. Pinned by `integration_commit_batching.rs`. So redb is durable per call, and BM25 visibility lags by up to 500 ms.
7. `upsert_insight` (`memory.rs:1293-1387`) merges content, tags and importance when the key exists, then re-indexes.
8. **`conflict.rs` does detection only.** `ConflictDetector::detect/scan` (`:65,132`) returns candidate pairs from lexical negation cues and writes nothing. Resolution lives in consolidation (`apply_plans` / `tag_conflict_pair` / `apply_merge`, `consolidate.rs:602,659,723`, behind `llm`). No write-time conflict handling exists.
9. The **entity graph is never updated on write.** New items are uncovered until the next offline extraction and load.

## 1.4 Consolidation (`consolidate.rs`, 2,240 LOC) — what it does, and who reads the output

Entry: `AgentMemory::consolidate` (`memory.rs:1427`). It fails fast if `synthesise` is set without an LLM (`:1482-1496`), flushes USAGE deltas (`:1503`), then calls the free function `consolidate()` (`consolidate.rs:1199`). The corpus snapshot excludes `amem-hold` items and condensations (`:1241-1254`).

| Step | What it does | Writes | Who reads the product | Nightly? |
|---|---|---|---|---|
| 0 Lint | read-only checks | `report.lint_issues` (391→446→426/night) | **nobody acts on them** (register research doc: 0→763 lint never actioned) | yes |
| 1 Jaccard merge | layer-1 near-duplicates | merged ITEMS, losers archived | search, after re-index at `memory.rs:1530-1587` (C68 fix) | yes: 48/88/71 merged per night |
| 1b cosine merge | layer-2 semantic duplicates | same | same | yes: 13/19/12 |
| 2 Conflict scan + LLM validation | 82–95 pairs sent, 34–55 false positives per night | plans applied (merge/archive/tag), or **held → `amem-hold/*` items** | **nobody**: 24–33 held per night, 249 accumulated | yes: 82–121 LLM calls/night (nemotron-3-nano:30b-cloud) |
| 2d `rescore_importance` | raises importance only | `metadata.importance` | archival test only (`consolidate.rs:1891`: `importance × decay < decay_floor`); **not ranking** (`memory.rs:800`) | yes: 27–52/night |
| 2e `infer_types` | appends `type:*` tags | tags | half-life ladder (kind → half-life) | yes: 11–15/night |
| 3 Decay archival | `importance × decay(USAGE-adjusted) < 0.05` and not `pinned` → archive | ARCHIVE, vector removal, graph removal; **fulltext doc NOT removed (C75)** | nothing retrieves ARCHIVE | yes: 61/107/83 archived per night |
| Evict + condense | `run_eviction` (`memory.rs:1019`) | condensations and hard deletes | — | **no**: `evict_archived` is not in OPTS (spec-08 R14) |
| Synthesis | `run_synthesis` (`memory.rs:1711`) | `synthesis/*` items | search, like any item | yes since 2026-09-25 |
| 5/6 Rebuild / recalibrate | HNSW tombstone rebuild at 20%; quantizer only on opt-in | index | — | as needed |

**Where the report goes:** the REST/MCP response → the cron summary line → `consolidate-health.sh` (7:00) → `amem metrics --append` (8:05). No person or agent reads those daily. On the one fully logged run (2026-09-25), **95 of the 98** merged keys were `workspace/activity/*`. Consolidation's merge budget is going to Hermes bookkeeping, not to knowledge [V].

## 1.5 Condense and synthesis — **Q1 answered**

**`condense.rs` (543 LOC) is built and wired, but has never run in production.** [V]
- It is a pure module: `condensed_key` (`:58`), `build_condensation` (truncates to `CONDENSED_MAX_CHARS=400`, `:41,121`), `classify_candidate` (`:195`), `condensation_proven` (`:234`: requires both the redb row and a committed BM25 doc).
- Its only runner is `AgentMemory::run_eviction` (`memory.rs:1019-1218`), called only from `consolidate` when `opts.evict_archived == true` (`memory.rs:1601`). The default is `false`. The nightly `OPTS` string (`amem-consolidate-cron.sh:50`) omits it, deliberately (spec-08 R14, register C79: "production sweep deliberately NOT enabled").
- **Proof it has not run:** every logged night shows `evict_candidates=0 evicted=0 evict_attempted=0` (2026-09-25 summary) and `memories_hard_deleted 0`. The 2026-09-25 JSON report has `eviction.candidates 0`.
- **Status: S5 is BUILT and DORMANT.** It is a correct safety net waiting on a human decision about the measured E2 loss: up to 5,949 of 6,350 chars discarded on one key (C79).

**`synthesis.rs` (897 LOC) is built, wired, has run once in production, and the nightly job has failed on both runs since.** [V]
- Pure selection and validation: `select_clusters` (`:151`; `MIN_CLUSTER_SIZE 3`, `MAX 16`, `MAX_SYNTHESIS_DEPTH 2`), `validate_draft` (`:345`: citations must be inside the cluster, ≥3, depth limit, content length). Constants: `MAX_SYNTHESIS_CALLS_PER_RUN 10`, `SYNTHESIS_DEADLINE_SECS 600`, `SYNTHESIS_IMPORTANCE 0.6` (`:35-62`).
- Runner: `AgentMemory::run_synthesis` (`memory.rs:1711`), called from `consolidate` when `opts.synthesise` (`memory.rs:1626`). Writes go through `store_insight`, so they are embedded and indexed like any item.
- **Production evidence:** the nightly OPTS contain `"synthesise":true` (`amem-consolidate-cron.sh:50`). On 2026-09-25 it ran: `clusters_found 7457, attempted 10, written 5, rejected_citations 5, clusters_deferred 7447, concepts_too_common 635` (host `consolidation.log.1.gz`). The live catalog holds the products: `synthesis/workspace/d1/{concept_graph, projects_amem, quality_gate, tool_call}` plus one `synthesis/claude-pi-delegation/d1/pidag_spe…`.
- **Quality, read by me:** poor. `quality_gate` reads: *"each instance demonstrates that infinite vicious loops become finite when every iterative step returns its result value to plan decisions."* It cites 17 loosely related items, from `insights/typeface-ai-and-jev` to `workspace/specs/demo-repo-p0-correctness`. `tool_call` is generic filler. `concept_graph` compresses a real finding but adds nothing the cited items lack. Clusters are formed from shared lexical concepts (`quality_gate`, `tool_call`), which are topical buckets, not arguments.
- **Since then:** 2026-09-26 and 2026-09-27 both returned `HTTP 500` about 131 s into the run. **[H]** Synthesis is implicated (the failure started the first run after the first successful synthesis run), but the cause is **unknown**, and the evidence is discarded twice over: `ApiError::into_response` never logs (`error.rs:47-62`), and the cron script deletes the body (`:115`). The journal shows only `LLM enhancer active` at 05:00:01, then nothing.
- **Status: S6 is BUILT, RAN ONCE (5 low-value items), and is now suspected of breaking the entire nightly consolidation.** The 2026-09-23 inventory ("0 refs, NOT BUILT") is stale; so is the grep premise ("proposal returns 0" is true because the design writes items, not proposals).
- **What would prove it runs:** a nightly summary line containing `synth_written=N` with `N>0`, *and* new `synthesis/*` keys with that night's timestamp in `GET /v1/memory/<topic>/catalog`.

## 1.6 Decay and retention

- **Half-life ladder** (`search.rs:105-124`) [A]:

  | Kinds | Half-life |
  |---|---|
  | rule, decision, architecture, spec, strategy | 365 d |
  | synthesis, summary | 180 d |
  | finding, insight, research, review, paper, doc, experiment | 90 d |
  | fix, incident, task, validation, benchmark, ops | 45 d |
  | activity, note | 14 d |
  | unknown | 29.5 d |

  Global scope doubles a *known* kind's half-life.
- **Query-time floor** (`search.rs:144-159`): 0.3 for durable kinds, 0.1 otherwise. `decay = floor + (1−floor)·mult` (`memory.rs:797-800`). Old items rank low but stay retrievable.
- **Usage** (`search.rs:160-266`): `USE_WEIGHT_SURFACED 0.2` (capped at 1.0), `USE_WEIGHT_READ 1.0`, 90-day window, multiplier ≤5.0, daily increment cap 3 (`types.rs:472`).
- **Archival** (consolidate Step 3): `importance × decay < decay_floor (0.05)` and not `pinned` → archive. Nightly `archive_grace_days 365` only matters when eviction is on, and it is off.
- **In practice:** archiving sweeps 61–107 items per night (5–9% of the store), mostly `activity` (14-day half-life). Nothing is hard-deleted. Archived bodies are unreachable to every retrieval surface, yet still sit in BM25 (C75), and can be overwritten (C77: 3 live events).

## 1.7 Retrieval (`memory.rs:697-816`, `search.rs`, `fulltext.rs`, `vector/*`)

1. Embed the query (384-d fastembed). Run two lanes in parallel, each over-fetching **`max(3k, 20)`** (`memory.rs:705`):
   - **Vector:** HNSW (`EF_SEARCH 64`, `M 16`, `EF_CONSTRUCTION 200`, `hnsw_backend.rs:58-61`) over int8-quantised vectors.
   - **BM25:** tantivy over `content` + `key_terms` (C53 fix), always `parse_query_lenient` (`fulltext.rs:394-408`, C55).
2. **RRF with k=60** (`memory.rs:746`).
3. Batch-read ITEMS and USAGE. Missing items (archived ghosts, C75) are dropped here, **after** they have used up candidate slots.
4. **Topic visibility filter after fusion** (`memory.rs:776-790`): Global, exact topic, or Shared. With the hook's k=3 the pool is 20 per lane, and only 41% of the store is visible to `workspace` (F3).
5. `final = rrf × (floor + (1−floor)·decay(kind, USAGE))` (`:800`). **Importance is not a factor.**
6. Sort, truncate to k, record `surfaced` for the returned k (`:806-810`).

**Which number belongs to which stage:** the no-loss gate (0.161264) measures **reachability**: can an item be found by a query built from its own vocabulary, at k=10, whole store, no topic filter (`examples/no_loss_gate.rs:13-17`). C48's 6.9% measures the **concept-graph lane's recovery** of BM25 misses (leave-one-out). G4 (71.1%) measures **whether the graph holds** facts that retrieval misses. G5 (+0.44) measures **judged answer quality** with 5 retrieved items (~1.2k chars each) ± ~12k chars of graph context, all topics. **None of these measures the hook's actual injection** (3×140 chars, topic `workspace`).

## 1.8 Derived indexes

| Index | Built | Maintained | Production reader | State |
|---|---|---|---|---|
| tantivy BM25 (`fulltext.rs`) | incrementally inside every write (buffered) | commit window; full rebuild only on version mismatch (`fulltext.rs:129-176`) | search | healthy, except **archived docs are never removed (C75)** |
| HNSW (`hnsw_backend.rs`) | rebuilt from VECTORS at startup; incremental insert per write | tombstone rebuild at 20% | search | healthy |
| Concept graph (`graph.rs`, 1,739 LOC) | incremental on write *if enabled* | never persisted (spec-05) | **none**: `retrieve_related` / `expand_query` have no route (C48); `retire_hubs` has 0 non-test callers | **OFF in production**, but the code default is ON (RSS 263 MB vs 199 MB) |
| Entity graph (`entity_graph*.rs`, `entity_reader.rs`) | offline: Claude Code extraction → `entity-cache.jsonl` → `amem entity-graph load` inside a stop/start window | **never** incremental; a snapshot | `GET /graph-context` → Hermes hook | **ON**, drifting: loaded at 1211 items, 1224 now |
| graph_lane / graph_lane_paired / eval / grade_gate | research harnesses | — | none (eval.rs is used by the `no_loss_gate` operator example) | research-only, always compiled except `grade_gate` |

**The lock constraint** (brief §2.7, consistent with the code): redb holds an exclusive file lock, so any out-of-process writer, or even reader (`amem entity-graph status`), fails while the service runs. Anything derived has to be built inside the service or in a downtime window. **Downtime has a cost nobody had counted:** `agent-memory-gate.sh` is `fail_closed: true` on `pre_tool_call`, so **every Hermes tool call is blocked** (exit 2) while amem is down (§2.9).

## 1.9 Client surfaces

**REST** (`routes/mod.rs:65-119`): `POST /:topic/insights`, `GET /:topic/search?q&k&type`, `GET /:topic/catalog`, `POST /:topic/upsert`, `GET /:topic/tag/:tag`, `GET|DELETE /:topic/items/*key` (GET records a **read**; DELETE soft-archives), `POST /v1/memory/consolidate` (**destructive, no dry run**: C82), `GET /:topic/graph-context` (cfg `entity-graph` + runtime flag, 404 when off), `GET /v1/health` (no auth; `build`, `store.live_items`, `flags.entity_graph_enabled`; **no index freshness or coverage**). [A, spot-checked V]

**CLI (`amem`)**: serve flags `--data-dir` (required, absolute), `--bind-addr 0.0.0.0`, `--bind-port 7420`, `--bearer-token`, `--concept-graph` (default **true**), `--entity-graph` (default false). Subcommands: `entity-graph load <cache> [--report]` and `entity-graph status` (both need cfg `entity-graph` and the lock), and `metrics --report|--append|--backfill`. No serve-time consolidation flags; those are request-body fields.

**MCP** (`mcp/src/tools.rs`, 7 tools): `store_insight`, `search_memory` (topic optional: **None searches all topics**, unlike the hook), `retrieve_by_tag`, `catalog_memory`, `upsert_insight`, `consolidate_memory` (`synthesise`, `evict_archived`, `rescore_importance`, `infer_types`, `llm_config`, `disable_llm`), `health_check`. **There is no `get_item` tool**, so no MCP path ever records a `read` (F7).

**How Hermes uses amem today** [V: hooks on disk, `~/.hermes/config.yaml:118-131`, `state.db`]:

| Hook / tool | Event | amem call | Writes | Scope and importance |
|---|---|---|---|---|
| `agent-memory-pre.sh` | every `pre_llm_call` | search k=3 + graph-context k=6, topic `workspace` | none (but bumps `surfaced`) | — |
| `agent-memory-gate.sh` | first `pre_tool_call` per task (fail-closed) | search k=5 | `workspace/activity/gate/<date>/<task>` "TASK START … Queried agent-memory with the task's own terms ('…')" | global, 0.5 |
| `agent-memory-ledger.sh` | every `post_tool_call` | — | `workspace/activity/ledger/<date>/<call>` | global, 0.3 |
| `agent-memory-write.sh` | `on_session_end` | — | `workspace/activity/<date>/t<turn>` heartbeat | global, 0.6 |
| MCP `store_insight` / `upsert` | the model's choice | — | deliberate insights | varies |
| MCP `search_memory` | the model's choice | all topics | — | — |

Hermes transcript counts (`state.db` `messages`, by `tool_name`):

| Date | 15 | 16 | 17 | 18 | 19 | 20 | 21 | 22 | 23 | 24 | 25 | 26 | 27 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| store/upsert | 4 | 3 | 54 | 24 | 28 | 38 | 25 | 23 | 10 | 13 | 12 | 8 | 7 |
| search | 22 | 0 | 6 | 5 | 27 | 0 | 10 | 4 | 0 | 5 | 12 | 3 | 4 |

**Deliberate writes are falling**, from 54/day to 7/day over ten days.

## 1.10 Operations

- **Timers** (UTC, `deploy/systemd/user/*.timer` via `amem-job@.service`): 05:00 consolidate · 05:30 backup · 05:45 no-loss gate (on a copy, real embedder, threshold 0.17) · 07:00 consolidate-health · 08:05 `amem metrics --append`. All are live on host (`systemctl --user list-timers`) [V].
- **Deploy ritual:** `deploy/deploy-amem.sh` builds, runs an sha256-verified scp, swaps atomically with a rollback copy, restarts, and verifies via `/v1/health.build_id`. **It builds default features (F6).** `deploy/install.sh` installs the repo unit, which **lacks `AGENT_MEMORY_ENTITY_GRAPH=true`**.
- **Gates:**
  - `cargo xtask lint` (clippy `--all-features --all-targets`, zero tolerance) and `fmt`.
  - `test` runs default **and** `--all-features`, with an anti-vacuity check.
  - `dead-code` (syn AST), `usage-check`, and `ci` (all of the above).
  - `deploy/audit-reachability.py` is a second, regex-based dead-code auditor; its baseline includes the false positive `bearer_auth`.
- **Observability:** nightly aggregates only (`metrics.jsonl`: gate rate, consolidation counters). **No per-request telemetry, no USAGE rollup, no alert channel.** The only per-access record is the Hermes-side `amem-access.log`.
- **No-loss trend** (host `no-loss-gate-summary.log`): 0.1255 (09-23) → 0.1456 → 0.1570 → 0.1566 → 0.1609 → **0.1613** (09-27). Headroom to 0.17 is **0.0087**. At the last three days' slope (~+0.0016/day) the gate fails in about **5 days**. **[H]** The rise may partly reflect bookkeeping growth and the stalled merge/archive.
- **Backups:** daily/weekly, 11–12 MB, items counted. Last: 2026-09-27T20:23 (1211 items, deb7dd4).

## 1.11 Tests and examples as the measurement surface

- **Integration tests** (26 core, 2 mcp, 9 server): write/read and commit batching, persistence, quantisation, hybrid search, consolidation, merge re-index (C68), stale tags (C71), inbox, infer types, usage (spec-04/06), eviction (spec-08), synthesis with mock and HTTP-stub LLM, entity-graph status and surface (`required-features`), metrics byte-parity with the retired scripts, and the one-binary/one-store topology.
- **What no test or gate covers:**
  1. The **Hermes injection as served** (k=3, 140 chars, topic `workspace`).
  2. **Consolidation with `synthesise:true` on a second run over its own outputs**, which is the shape that has failed in production twice. **[H]**
  3. The **production feature set** (`server --features entity-graph,llm` → core `fastembed-onnx,llm,entity-graph`, no `qdrant`/`client`). `xtask test` compiles only "none" and "all" (`xtask/src/test_task.rs`), and C116's warning shows the subsets differ.
  4. **BM25 ghost documents' effect on recall** (C75).
  5. **An alert when the nightly job fails.**
- **Examples (24):**
  - *Operator tools:* `no_loss_gate`, `evict_probe`, `archive_census`, `entity_extract_corpus`, `entity_load` (superseded by the CLI).
  - *G4/G5 harnesses:* `entity_{eval, grade, questions, ask, spike}`.
  - *Closed-negative research probes (C48/C55/specs 09–11):* `c48_{loo, seedcheck, sweep}`, `c55_decompose`, `graph_{df1_diag, dump, health, masked, paired, roundtrip, stage0}`, `precision_viability`.
  - *Evidence probes:* `synthesis_probe`, `usage_retention_probe`.

## 1.12 Coverage table: every file

Findings refs (F#, P#) point to Part 2. State: **H** = healthy, **S** = suspect, **D** = dead or research-only, **U** = unmeasured, **R** = retired.

### crates/core/src (32 files, 19,253 LOC)

| path | what it does | state | refs |
|---|---|---|---|
| client.rs (518) | reqwest REST client mirroring AgentMemory (feature `client`) | D: enabled in mcp, zero callers | P9 |
| condense.rs (543) | condensation key/build/classify/proof; pure | H, dormant (evict off) | Q1 |
| config.rs (130) | `MemoryConfig`, `VectorBackendKind`; `concept_graph_enabled` default true | S: default re-enables a lane closed as negative | P9 |
| conflict.rs (380) | lexical negation conflict *detection*; writes nothing | H; its product (hold plans) is unread | F4, P6 |
| consolidate.rs (2,240) | lint/merge/conflict/rescore/types/decay-archive orchestration | S: **nightly 500 ×2**; `fnv1a_hex` dead under fastembed (C116) | F1, P1 |
| embedder.rs (229) | Embedder trait; Mock + FastEmbed 384-d | H | — |
| entity_graph.rs (431) | GraphBuilder for entities/relations; pure | H, used only via load | Q5 |
| entity_graph_io.rs (424) | extraction cache JSONL → BuiltGraph; extraction constants | H, offline only | Q5 |
| entity_reader.rs (468) | query → GraphContext (entities, relations) | H, **in production** | F5, Q2 |
| error.rs (221) | Error enum (StorageTransaction boxed → 88 B) | H | — |
| eval.rs (473) | `no_loss_probe` harness | H: operator tool via `no_loss_gate` | — |
| fulltext.rs (457) | tantivy BM25; lenient parser; key_terms | S: C75 ghost docs | F8, P7 |
| grade_gate.rs (329) | G5 statistics/verdict | D in production (example-only); keep as harness | F5 |
| graph.rs (1,739) | concept graph; `expand_query` and `retire_hubs` uncalled | D: lane closed negative ×3 | P9 |
| graph_lane.rs (700) | LOO/masked recall probes | D: research, always compiled | P9 |
| graph_lane_paired.rs (1,079) | paired-arm probes | D: research, always compiled | P9 |
| lib.rs (104) | module wiring | H | — |
| llm/mod.rs (1,308) | Ollama client, LlmConfig (`llm-config.json`) | H; the 500 may originate in LLM calls [H] | F1 |
| llm/prompts.rs (132) | conflict/merge/synthesis prompts | U: synthesis output quality poor | P8 |
| llm/validator.rs (457) | ConflictValidator, MergeSynthesiser, LlmEnhancer | U: 34–55 false positives/night | P6 |
| memory.rs (2,105) | AgentMemory facade: write, search, consolidate, evict, synthesis | H; F3/F7 policy issues live here | F3, F7 |
| quantize.rs (299) | int8 per-dimension codebook | H | — |
| search.rs (709) | RRF, decay ladder, usage math | H; importance unused | F7 |
| store/mod.rs (9) | re-exports | H | — |
| store/redb_store.rs (1,391) | redb CRUD, indexes, archive, usage, entity tables | S: C77 overwrite at `:373` | F8 |
| store/schema.rs (133) | 13 table definitions | H | — |
| synthesis.rs (897) | cluster selection and draft validation | S: ran once, low value, suspected in F1 | F1, P8 |
| types.rs (554) | MemoryItem, Metadata, UsageRecord, scopes | H | — |
| vector/backend.rs (106) | VectorBackend trait (Qdrant seam) | H | — |
| vector/hnsw_backend.rs (557) | embedded HNSW + quantisation + rebuild | H | — |
| vector/mod.rs (12) | re-exports | H | — |
| vector/qdrant_backend.rs (119) | Qdrant backend (feature `qdrant`) | U: never compiled in production; a deliberate seam | P9 |

### crates/server/src (22 files, 4,257 LOC)

| path | what | state | refs |
|---|---|---|---|
| auth.rs (55) | bearer middleware (plain `!=` compare) | H/S (not constant-time; LAN only) | — |
| config.rs (467) | clap config: serve flags + subcommands | S: concept-graph default true | P9 |
| entity_graph_cli.rs (174) | `entity-graph load/status` | H; needs the lock (downtime) | Q5 |
| error.rs (63) | ApiError → status; **never logs** | **S: hides F1** | F1, P1 |
| identity.rs (456) | build identity for `--version` and health | H (`identity_pretty` uncalled, C109) | P9 |
| lib.rs (26) | library surface for tests | H | — |
| logging.rs (206) | tracing init, startup line | S: no per-request retrieval log | P5 |
| main.rs (203) | entry and dispatch | H | — |
| metrics.rs (736) | `metrics --report` trend and threshold ETA | H; blind to failed nights (null) | P1 |
| metrics_append.rs (400) | nightly row writer | H | — |
| metrics_backfill.rs (371) | rebuild the series from rotated logs (`default_backfill_out` uncalled, C109) | H | — |
| routes/catalog.rs (35) | topic catalog; no side effects | H | — |
| routes/consolidate.rs (205) | POST consolidate; DTO mirror | S: destructive, no dry run (C82) | P1 |
| routes/graph_context.rs (108) | entity context route | H; measured-negative lane | Q2 |
| routes/health.rs (92) | health; no freshness | S | P4 |
| routes/insights.rs (97) | store insight | H | — |
| routes/items.rs (166) | GET (records `read`) / DELETE (archive) | H; unused by Hermes | F7 |
| routes/mod.rs (140) | router composition | H | — |
| routes/search.rs (69) | search | H | — |
| routes/tags.rs (46) | by tag, post-hoc scope filter | H | — |
| routes/upsert.rs (101) | upsert | H | — |
| state.rs (41) | AppState | H | — |

### crates/mcp/src

| path | what | state | refs |
|---|---|---|---|
| lib.rs (71) | `build_router`, stateless Streamable HTTP | H | — |
| config.rs (61) | McpConfig for the retired standalone binary | D | P9 |
| tools.rs (1,196) | 7 tools; no `get_item` | H/S (no read signal) | F7 |

### xtask/src

| path | what | state | refs |
|---|---|---|---|
| main.rs (195) | dispatcher | H | — |
| gate.rs (441) | lint/fmt zero gate | H | — |
| test_task.rs (260) | default + all-features test runs | S: production feature set never built | P10 |
| dead_code.rs (854) | AST dead-code audit | H (C109 red-by-design items) | — |

### Tests (37 files)

All are **H**: they pin their behaviours as described in §1.11. No test pins the served-injection shape, the second-run synthesis path, or the production feature set (P10).

Files: `integration_{catalog_upsert, commit_batching, concept_graph_flag, consolidate, entity_graph_status, eval_harness, evict, fulltext_key_terms, graph_derived, graph_lane, hybrid_search, inbox, infer_types, merge_reindex, persistence, phase4_optimizations, phase5_quantization, stale_tag_reindex, store, synthesis, synthesis_llm, test_support_cleanup, usage, usage_retention, validation_failure}.rs`, `test_support.rs`; mcp `consolidate_parity.rs`, `mcp_smoke.rs`; server `consolidate_parity.rs`, `consolidate_report_wire.rs`, `health_identity.rs`, `http_smoke.rs`, `integration_entity_graph_surface.rs`, `merged_router.rs`, `metrics_{append, backfill, report}_parity.rs`.

`integration_graph_lane.rs` (1,519 LOC) and `integration_concept_graph_flag.rs` maintain a closed-negative lane (P9).

### Examples (24) and benches

| Group | Files | State |
|---|---|---|
| Operator tools | `no_loss_gate`, `evict_probe`, `archive_census`, `entity_extract_corpus` | H |
| Superseded | `entity_load` (replaced by the CLI) | R |
| Harnesses | `entity_eval`, `entity_grade`, `entity_questions`, `entity_ask`, `entity_spike` | H (harness) |
| Closed-negative probes | `c48_loo`, `c48_seedcheck`, `c48_sweep`, `c55_decompose`, `graph_df1_diag`, `graph_dump`, `graph_health`, `graph_masked`, `graph_paired`, `graph_roundtrip`, `graph_stage0`, `precision_viability` | D (evidence instruments; P9) |
| Evidence probes | `synthesis_probe`, `usage_retention_probe` | H |
| Benches | `benches/memory_benches.rs` | U |

### deploy/

| path | state | refs |
|---|---|---|
| deploy-amem.sh | **S: builds without `entity-graph`** | F6, P3 |
| install.sh | S: installs a unit without the lane flag | F6, P3 |
| cron/amem-consolidate-cron.sh | **S: deletes the error body** | F1, P1 |
| cron/amem-backup.sh | H | — |
| cron/amem-daily-status.sh | H: the only human-facing daily brief (runs from the workstation over ssh) | §3 |
| consolidate-health.sh (+selfcheck) | S: detects failure, alerts nobody | F1 |
| no-loss-gate.sh (+selfcheck) | H; about 5 days from threshold | §1.10 |
| audit-reachability.py + reachability-baseline.json | D: duplicates `xtask dead-code`; has a false positive | P9 |
| check-ollama-usage.py | H (ops diagnostic) | — |
| drift-manifest.json | S: does not cover the service unit's env or the build features | P3 |
| systemd/amem.service | **S: drifts from the live unit** | F6 |
| systemd/user/*.timer, amem-job@.service, amem-metrics-append.service | H | — |
| *.retired-2026092* (3 files) | R: still sitting in `deploy/` | P9 |
| systemd/README.md | H | — |

### Docs and specs

| path | state | note |
|---|---|---|
| HANDOFF.md | **stale** (lines 6-8 and the final section say the lane is OFF) | P11 |
| docs/INDEX.md | **stale** (line 13) | P11 |
| README.md, PLAN.md | **stale** (two ports; `crates/agent-memory/`) | P11 |
| ARCHITECTURE.md | current to 09-25; silent on specs 09–13 | P11 |
| CLAUDE.md, AGENTS.md, module READMEs (×10) | current | — |
| docs/04-codebase-audit.md | current (09-24) | — |
| docs/04-development/* (8 files) | dated snapshots; opus replan corrects CONCEPT-GRAPH.md:226 | — |
| docs/ops/CONCEPT-GRAPH.md | S: line 226 still carries the refuted PPMI sentence | P11 |
| docs/ops/HERMES-GRAPH-CONTEXT-HOOK.md | S: latency 0.09 s vs a measured ~1.0 s | Premise 7 |
| docs/ops/DEPLOY-ENTITY-GRAPH-LANE-2026-09-27.md, KNOWLEDGE-PRESERVATION.md, DISASTER-RECOVERY.md, OBSERVABILITY.md, MEASUREMENT-HARNESS.md, MEMORY-SYNTHESIS.md, OLLAMA-CLOUD-COST-AND-LIMITS.md, SINGLE-PROCESS-TOPOLOGY.md, single-process-deploy-caveats.md, USING-AMEM*.md, RETIRED-two-process-topology.md, host-native-*.md, HOST-NATIVE-CUTOVER.md | current | MEMORY-SYNTHESIS.md never states production-run status |
| specs/01..13 (+ parts) | landed; **status headers in 02–09, 12, 13 still say "SPECIFIED — not yet dispatched"** (11 says "ready", 13 "awaiting") | P11 |
| specs/checks/* | H (acceptance tooling; `13-grade-via-claude.py` is reusable for §2.4) | — |

---

# PART 2 — FINDINGS AND PROPOSALS

## 2.1 Ranked findings

The detail for F1–F8 is in the executive summary. Each is listed here with its utility mechanism, effort, risk, and the measurement that would confirm or refute it.

| # | Why it matters day to day | Effort | Risk | Confirm/refute by |
|---|---|---|---|---|
| F1 consolidation 500 | No merges, typing or archiving → bookkeeping accumulates and the hook's pool dilutes; gate headroom shrinks | S+M | none (diagnosis on a copy) | Reproduce on the 20:23 backup, spare port, same OPTS; capture the body. Then try the same OPTS with `synthesise:false`. |
| F2 140-char items | The model gets titles; it must call tools again or guess; graph lines dominate | S | Prompt growth (bounded) | §2.4 harness: useful-hit rate, A vs B |
| F3 41% pool | Recall never sees `claude-pi-delegation`/`pii`/`pidag` work | S/M | More off-topic hits | Offline: fraction of real turns whose best judged item is outside `workspace` visibility |
| F4 bookkeeping pollution | Top-3 slots spent on "TASK START … got 3 hits" rows | S | Loses the user-requested audit trail if moved carelessly | Share of injected keys under `workspace/activity*` (log keys, §3.3) |
| F5 G5 validity | The product decision rests on a number measuring another configuration | S | — | Re-judge the 40 in both orders (80 calls); re-run on the production-shaped arm |
| F6 deploy drift | The next routine deploy silently removes the graph block | S | — | `grep features deploy-amem.sh`; diff of unit env |
| F7 degenerate usage signal | Retention rewards "was retrieved", not "was used"; importance inert | M | Ranking change → needs measurement | Correlate `surfaced` with judged usefulness on the §2.4 sample |
| F8 C75/C77 | Knowledge loss (rule breach); BM25 slot waste | M | Data path; decision required | C77 counter in the report (`archive_overwrites`); a BM25 ghost share probe on a copy |
| F9 held plans (249) | 20% of the store is unread LLM output; 82–121 LLM calls/night | S (decision) | — | Count of held plans ever resolved (expected 0) |
| F10 synthesis quality | Low-value, generic items at importance 0.6 enter the pool | S | — | Judge the 5 existing items for usefulness |
| F11 no alert path | Every failure so far was found by accident | S | — | — |
| F12 hook fires on housekeeping calls | "Review the conversation above and update the skill library" gets 2.1k chars of memory and ~1 s of latency | S | — | Access log shows 2/4 accesses were housekeeping |

## 2.2 Q2 — the right role for graph-derived context

**The forensics on the evidence** (all [V] from `/projects/_tmp/eg`):

- **Position bias.** `scores.jsonl` stores raw slot scores (`base`=slot A, `graph`=slot B) with a `swap` flag.
  - Across the 13 decisive questions, **slot B won 10**.
  - Graph shown in slot B (no swap): **6 wins, 0 losses** (q2, 6, 8, 12, 14, 28).
  - Graph shown in slot A: **2 wins, 2 CLEAN losses** (q7, q13 wins; q3, q31 losses) plus 2 confounded losses (q5, q37).
  - Alternating the swap cancels the bias **in the mean**, but not per question. The "sharpest" losses coincide with the disfavoured slot.
- **q31 (−6, CLEAN).** Both arms' material truncates the gold item at the same point (`…exatamente o que o usuario observo...`). The confirming test ("gravar em bancada (US…") lies past the cut. The **reference given to the judge was truncated too**. The graph arm answered "the material does not state the test; I'd be fabricating". The base arm offered a plausible reading of the dmesg lines. The judge scored the hedge 2 and the confabulation 8. This is a truncation defect plus a judge that rewards confident answers. **It is not the graph misleading the model.** Across all 200 base items the material shows 150 truncation marks.
- **q37 (−6, confounded).** Both arms answered "16". The graph arm cited the wrong *instance*: timestamp 10:49:57Z, a different run. Its graph block held **8 near-identical `deepseek-v4.1-flash → cli` relations drawn from different runs**. **This is the real structural failure class: instance-specific questions over repetitive event logs.** Entity extraction merges instances into one entity, and the relations lose their instance identity.
- **q3 (−3, CLEAN).** The gold is a withheld conflict plan. The graph block is dominated by `conflict plan → temporal/contextual/tag conflict` relations: meta-noise about amem's own bookkeeping.
- **Population.** 9 of 40 gold items are `amem-hold/*` plans, 1 is a heartbeat. 48 of 200 retrieved base items (24%) were hold plans, because G5 searched all topics. The production hook never sees hold items.
- **Significance.** CLEAN 8W/2L: one-sided sign test p ≈ 0.055. Mean +0.44 against a +0.50 bar. **The honest reading is "small, probably positive, not established", not "harmful".**
- **What wins:** q6 (+7) and q28/q13 (+5). In each case the graph supplied the **specific relational fact** (e.g. `worker -> pi: invokes with the wrong flag`) that a truncated or peripheral item lacked.

**Plausible winning classes:** relational and multi-hop ("what connects X and Y", "what does X depend on or break"); entity-centric orientation ("what do we know about <tool/project>"); and cases where items are truncated. **Plausible losing classes:** instance- or event-specific questions (which run, when, what value) over repetitive activity logs; and questions about amem's own bookkeeping.

**Recommendation: keep it as an opt-in pointer, but shrink and gate it.** Do not retire it: G4 = 71.1% and 8W/2L say it holds something. Do not grow it either.
1. Cap the graph block at ≤25% of the injected budget. Today it is about 70%.
2. Drop relations whose source and target are the same pair repeated more than twice (the q37 pattern).
3. Exclude entities that come only from `workspace/activity*` and `amem-hold/*` items.
4. Measure the production shape before investing in freshness (Q5).

**The single discriminating measurement:** re-judge the existing 40 G5 materials **in both orders** (80 sonnet calls, under 1 hour) and average per question.
- If the graph arm's CLEAN mean gain stays below +0.25 with order effects removed, retire the injection to opt-in-per-query.
- If it reaches ≥ +0.50, the FAIL was a judge artefact.

A second, production-shaped run (3 items × N chars ± a capped graph block, `workspace` topic, questions drawn from real Hermes turns) is the one that should decide the header's number (§2.8, M2).

## 2.3 Q3 — ranking the sources of everyday utility

| Rank | Source | Evidence of current state | Expected everyday effect |
|---|---|---|---|
| 1 | **Injection policy** (what, how much, when) | 3×140 chars; graph about 70%; fires on housekeeping calls; the same retrieval on every call of a turn | **Highest.** Retrieval already finds gold 90% of the time in G5 conditions, and the hook discards the content. Cheap, outside the ranking path. |
| 2 | **Retrieval scope and pool hygiene** (topic visibility, bookkeeping, hold plans, C75 ghosts) | 41% visible; 15% of the visible pool is bookkeeping; `TASK START` echoes queries | High: frees top-3 slots for knowledge |
| 3 | **Consolidation reliability** | 2 silent failures; merges spent on bookkeeping | Medium-high: a precondition for 2 |
| 4 | **Attribution/confidence markers** | Items injected without date, kind or topic; the graph header is static text | Medium: lets the model weigh stale vs current (the date and type are already in metadata) |
| 5 | **Usage feedback** | `read` never recorded; `surfaced` is self-reinforcing | Medium, long-term; needs the §2.4 signal first |
| 6 | Freshness of derived indexes | Entity graph drifts about 13 items/day | Low-medium, conditional on Q2 |
| 7 | Retention/decay | Works; ladder sensible; importance inert | Low (fix importance only if a measurement pays for it) |
| 8 | Conflict resolution | 249 unread held plans; 55 false positives/night | Low utility, high cost (LLM spend and pollution) → P6 |
| 9 | Synthesis across items | 5 items, generic; 7,447 clusters deferred | **Lowest today.** Revisit only with a question-driven design (synthesise *answers to recurring questions*, not lexical clusters) |

**The single best one is the injection policy (P2).** It is the only lever that changes every model call today. It needs no Rust change and no ranking change, and it can be measured in under an hour on real turns.

## 2.4 Q4 — the metric for "amem improved our conversation or implementation"

**Primary metric: Injected-Context Usefulness (ICU) on real turns.**
- **Sample.** 40 real Hermes user turns from `~/.hermes/state.db` (`messages`, `role='user'`), from the last 14 days, stratified by day.
  - Exclude synthetic and housekeeping prompts: `Review the conversation above…`, `Say only OK`, `indicator-test*`, `ledger-check`, and prompts under 5 tokens.
  - Fix the seed and freeze the sample list in a file **before** any arm is built.
- **Arms.** Build the context each arm *would have injected*. Do this against a **store copy** (the latest backup) served by `amem` on a spare port, never production: `search` writes USAGE. Replay the hook's own logic with a parameterised copy of the script.
  - **A** = today's hook (k=3, 140 chars, `workspace`, graph ≤1600).
  - **B** = the proposed policy (P2).
- **Judge.** Sonnet via `claude -p`, reusing the `specs/checks/13-grade-via-claude.py` pattern. For each turn, the judge sees the user message **plus the turn's actual subsequent transcript** (tool calls and the final answer). For each injected unit (item or graph line) it assigns one label: `useful` (contains a fact the turn used or needed), `related`, `irrelevant`, or `misleading`.
- **Metrics.**
  - **useful-hit rate** = the share of turns with ≥1 `useful` unit.
  - **precision** = `useful` units ÷ injected units.
  - **misleading rate**.
  - **chars per useful unit**.
- **Pre-registered threshold (B replaces A):** useful-hit rate B − A ≥ **+10 pts**, **and** misleading rate B ≤ A + 2 pts, **and** median injected chars ≤ 4000. The threshold is written before the run and never moved.
- **Cost:** 40 turns × 2 arms = 80 judge calls plus replay, well under 1 hour.
- **Why it is hard to game:** real turns, a frozen sample, labels judged against what the turn actually did, and a misleading-rate guard. The known bias favours **A**, because the transcripts were produced with A's context, so a B win is conservative.
- **Weaknesses:** usefulness is not outcome; the hindsight judge can over-credit loosely related items; 40 turns is a small sample. Double-label 10 turns with a second judge run to estimate agreement, and report it next to the result.

**Secondary daily proxy (no LLM, runs every day):** the **echo rate**. For each hook firing, did the final assistant message of that turn contain an injected key, or at least 3 rare terms from an injected item? Computed from `state.db` joined with the access log. The access log needs to record injected keys (P5).
- It is gameable and lexical. It is a trend line, never a gate.

**For implementation work:** use the same ICU harness on Claude Code / pi sessions when those inject amem context. **Re-derivation proxy:** in turns where amem held a relevant item (judged), count the tool calls that re-discovered the same fact (grep/read of the same file or topic). The metric is the reduction in those calls between arms. It is expensive to label, so run it monthly, not daily.

## 2.5 Q5 — freshness of derived indexes under the exclusive single-writer lock

| Option | Cost | Risk | Blast radius | Verdict |
|---|---|---|---|---|
| **Scheduled stop → load → start window** (today's method) | S (a script) | **Blocks every Hermes tool call during the window** (fail-closed gate); a failed start leaves amem down; timing collides with 05:00–05:45 jobs | Hermes entirely, for the window | Acceptable only as the manual fallback |
| **In-service admin load endpoint** (`POST /v1/admin/entity-graph/load {cache_path, dry_run}`, bearer-required, flag-gated default off; runs `replace_entity_graph` in the service's own write transaction and reads back) | M | A new mutating endpoint (the C82 class) → needs a dry-run default, explicit naming and an audit log line | Graph tables only; ITEMS untouched (`items_total` invariant already proven by the CLI's read-back) | **Recommended if Q2 keeps the lane** |
| **Incremental indexing inside the write transaction** | L | Needs LLM extraction on the write path → latency, cost, failures on writes | Every write | **Reject**: violates "no LLM on hot paths" and couples writes to Ollama/Claude availability |
| **Freshness in `/v1/health`**: `entity_graph:{loaded_at, items_at_load, items_now, coverage, uncovered_since_load}` | S | none (read-only) | none | **Do first, regardless** |

**Recommendation:** health freshness fields now (P4). The in-service load endpoint comes only after M2 shows the production-shaped graph block earns its budget. The extraction side stays offline and incremental: extract only keys missing from `entity-cache.jsonl`, keyed by item key plus a content hash. Add a nightly or weekly load step after backup that calls the in-service endpoint. **Never** schedule a stop window while the fail-closed gate is live.

## 2.6 Q6 — what to retire or delete

**Retirement here means `mv` to `_retired/` or a feature gate. Nothing is deleted by an agent.**
1. **The concept-graph lane**: `graph.rs` query side (`expand_query`, `retrieve_related`, `retire_hubs`), `graph_lane.rs`, `graph_lane_paired.rs`, 12 `graph_*`/`c48_*`/`c55_*`/`precision_viability` examples, and `integration_graph_lane.rs`. It closed negative three times (C48 6.9%; G1 2.19–2.38%; G2 ratio 0.10; Stage-7 2.79 pts).
   - **Step 1:** flip the `--concept-graph` default to `false`. Today a fresh deploy without the env var silently re-enables a 64 MB-RSS lane with no reader.
   - **Step 2:** put the research modules behind a `research` cargo feature so the product build stops compiling about 2,300 LOC of probes.
   - Keep the write-side `graph.rs` only if something reads it; nothing does.
2. **Hold-plan generation** (249 unread items, 82–121 LLM calls/night): stop persisting held plans as items, or give them a TTL, or surface them in a weekly human digest. **User decision** (§2.11).
3. **Hermes ledger rows as amem items**: they are an audit log, not knowledge → move them to a local JSONL on the Hermes host or to a non-global topic. **User decision**: the user asked for it.
4. `client.rs` (compiled into mcp, zero callers); `mcp/src/config.rs` (`McpConfig`, retired binary); `deploy/audit-reachability.py` + `reachability-baseline.json` (duplicates `xtask dead-code`; `bearer_auth` false positive); the 3 `deploy/*.retired-*` files → `deploy/_retired/`; `examples/entity_load.rs` (superseded by the CLI).
5. **Stale docs** (P11): `HANDOFF.md` head and final section; `docs/INDEX.md:13`; `README.md`; `PLAN.md`; spec status headers 02–09, 12, 13; `CONCEPT-GRAPH.md:226`; the hook's SQLite comment; `HERMES-GRAPH-CONTEXT-HOOK.md` latency.
6. **Gates that cannot see a feature combination:**
   - `xtask test` runs none and all, but **never the production set**.
   - C116's `fnv1a_hex` warning lives only in `fastembed-onnx` builds.
   - C109 dead-code findings are red by design.
   - Add one matrix leg that equals the deployed build (P10).
7. **Keep**, even though unmeasured: `qdrant_backend.rs` (the architecture's declared seam), `eval.rs` (operator gate), and `grade_gate.rs` plus the entity harness examples (needed for M1/M2).

## 2.7 Detailed proposals (design level; all additive, flag-gated, one binary)

**P1 — Make consolidation failures visible, then fix the root cause.** [F1]
- *Mechanism:*
  - (a) Log every `ApiError` at `error!` level inside the handler before it becomes a response, with the route and the error text. This lives in the repo (server), with no behaviour change.
  - (b) The cron script keeps the failing body: move `$part` to `$STATE_DIR/consolidate-error-<ts>.json` instead of `rm`, and bound the count.
  - (c) `consolidate-health.sh` also writes a one-line `ALERT` into `amem-daily-status.sh` output, which already reaches a human.
  - (d) Root-cause on the latest backup copy on a spare port with the same OPTS, then bisect OPTS (`synthesise` on/off) and read the body.
- *Touches:* `server/src/error.rs` or the route layer; `deploy/cron/amem-consolidate-cron.sh:111-116`; `deploy/consolidate-health.sh`.
- *Order:* (b) before tonight's run if at all possible (it is a script sync, not a binary deploy); (a) with the next deploy.
- *Must not break:* the cron's exit codes (health parses the summary line), the no-loss rule (diagnosis on a copy only, never `POST /consolidate` on live: C82).
- *Interim option:* run tonight with `AMEM_CONSOLIDATE_OPTS` minus `synthesise`. The env override exists at `:50`. **User decision.**

**P2 — An injection policy that carries content.** [F2, F12] *Hook-side, outside the repo.*
- *Mechanism:*
  - Items: k=3, but each carries `min(len, 600)` chars, prefixed by `type · topic · date` taken from the search response fields. The top-1 item may take up to 1,200 chars.
  - Graph block ≤ 500 chars and ≤ 25% of the block; include it only if ≥2 entities matched a query term; drop duplicate `source→target` relations beyond 2; drop entities sourced only from `workspace/activity*` or `amem-hold/*` (needs `graph-context` to return source keys, or a client-side name filter).
  - Skip injection on Hermes housekeeping prompts (a regex on the known prefixes).
  - Cache retrieval per `(task_id, turn_id)` so later model calls in the same turn reuse it (≈1 s saved per call).
- *Must not break:* fail-open, the 4,000-char cap, the kill switches, the access log.
- *Gate:* §2.4 ICU, pre-registered.

**P3 — Make production reproducible from the repo.** [F6]
- `deploy-amem.sh` builds `--features entity-graph,llm`. `deploy/systemd/amem.service` carries `AGENT_MEMORY_ENTITY_GRAPH=true` (or an explicit `=false` with a comment, per decision).
- Extend `drift-manifest.json` to diff the **live unit's `Environment=` lines** and the **running `build.features`**. That means adding a `features` field to `/v1/health.build`, set at compile time.
- Update HANDOFF/INDEX.
- *Gate:* the deploy script refuses to proceed if the live health reports `entity_graph_enabled:true` but the built binary lacks the feature.

**P4 — Freshness in `/v1/health`.** [Q5] Add `entity_graph: {loaded_at, items_at_load, items_now, coverage_at_load}` (stored in `META` by the loader) and `last_consolidation: {at, ok, error?}` (in-memory, set by the consolidate route). Read-only, additive.

**P5 — Per-access observability without new infrastructure.**
- The hook's access-log line adds `keys=k1,k2,k3` and `graph_chars=` / `item_chars=`.
- A server-side `tracing::info!` per search records `(topic, k, returned, top_score, zero_hit)`, not the query text. It lands in the journal already collected.
- Enables §3.3 and the echo rate.

**P6 — Stop the bookkeeping and plan pollution** (decisions §2.11).
- Hooks write ledger/gate/heartbeat with `scope: topic` in a dedicated topic (`hermes-activity`), not `global`.
- The gate's `TASK START` stops echoing query terms: put them in a tag, or drop them.
- Consolidation's held plans get a TTL archive after 30 days, or stop being persisted when `auto_resolvable=false` and the type is `false_positive`.
- Existing items are left to decay (14-day half-life). **Nothing is deleted.**

**P7 — Close C77 and C75** (knowledge rule and BM25 hygiene).
- C77: append-only `ARCHIVE` keyed by `(key, archived_at)`. This is the register's own recommended option; "nothing reads ARCHIVE today" makes it free.
- C75: remove the fulltext doc on archive, with a reversible restore path that re-indexes.
- *Must not break:* the no-loss gate (C78: the gate is blind to the archive, so add an archive-census invariant `archive_rows_after ≥ archive_rows_before`).
- *Gate:* `archive_census` on a copy before and after, plus the no-loss gate.

**P8 — Synthesis: stop or redesign, don't tune.** Pending P1's root cause, set `synthesise:false` nightly. If revisited, cluster on **recurring query intents from the access log** (what people actually ask) rather than lexical concepts, and gate on ICU.

**P9 — Retire dead weight** (per §2.6), as `mv` and feature gates.

**P10 — A gate matrix leg equal to production.** `xtask test` adds `cargo test -p agent-memory-server --features entity-graph,llm`, and `lint` adds a clippy run for the same set. Fix C116 at its site.

**P11 — Doc truth pass.** HANDOFF/INDEX lane state, README/PLAN (mark as historical), spec status headers, CONCEPT-GRAPH.md:226, hook docs.

**P12 — A `read` signal from real use** (after M1). When the model *cites* an injected key, or fetches it via a new MCP `get_item` tool, record a `read`. That turns USAGE into a usefulness signal. It is ranking-affecting, so it is gated on M3.

## 2.8 Measurement plan (pre-registered; each runs in under ~1 hour)

| ID | Question | Harness | Threshold (written before the run) |
|---|---|---|---|
| **M0** | What makes consolidation 500? | Latest backup → `_tmp` copy → `amem` on a spare port → `POST /consolidate` with production OPTS, then with `synthesise:false` | A diagnosis, not a pass/fail. **Exit:** the error body is captured, and the run succeeds with the bisected OPTS |
| **M1** | Does P2 beat today's injection? | ICU §2.4, 40 real turns, A vs B | useful-hit +10 pts, misleading ≤ +2 pts, chars ≤ 4000 |
| **M2** | Is the graph block worth its chars *as served*? | ICU with arms B vs B-without-graph | Keep the graph if useful-hit(B) − useful-hit(B−g) ≥ +5 pts **and** misleading not higher; else set the default `AGENT_MEMORY_GRAPH_IN_CONTEXT=0` |
| **M3** | Is G5's FAIL an order artefact? | Re-judge the 40 materials in both orders; average per question | Mean CLEAN gain ≥ +0.50 → the header can say "PASS on order-balanced re-judge"; < +0.25 → demote to opt-in |
| **M4** | How much of the hook pool is bookkeeping? | Offline replay of M1's 40 queries on the copy; share of top-3 keys matching `workspace/activity*` | Baseline measurement; P6 target ≤ 5% |
| **M5** | Topic scope | Same replay with `workspace` vs all-topics search: share of turns whose best judged-useful item is outside `workspace` visibility | ≥ 15% → propose an all-topics or multi-topic query (decision) |
| **M6** | C75 ghost cost | On a copy: share of BM25 top-20 slots taken by archived keys over the M1 queries | ≥ 10% → P7 priority up |
| **Daily** | Is amem used? | §3.3 numbers | Trend only |

## 2.9 Risks and ordering traps

1. **Never test `POST /v1/memory/consolidate` on live** (C82). It mutates and archives. All of M0 runs on a copy. `search` and `graph-context` also write USAGE, so every replay runs on a copy as well.
2. **The fail-closed gate plus any amem downtime blocks all Hermes tool use.** This covers entity-graph loads, deploys and restarts. Announce windows, or temporarily set `HERMES_SAFE_MODE` in the session. **Never schedule an unattended stop.**
3. **Routine deploy silently drops the graph context** (F6) and any other manually built feature. Fix P3 before the next deploy.
4. **Tonight's 05:00 UTC run will probably 500 again.** Each failed night means no merging, so bookkeeping and the gate rate keep rising. The gate is about 5 days from its threshold. Do not "fix" the gate by raising its threshold.
5. **Turning on `evict_archived`** is the only hard-delete path. Keep it off until C77 is closed (P7) and a human accepts the E2 loss.
6. **Changing hook write scope** (P6) changes the user-requested audit behaviour. Move it, don't drop it. Existing global rows stay and decay.
7. **Graph block changes** must keep fail-open semantics. An empty block must never become an error string in the prompt.
8. **Hook edits are skipped by already-running sessions** (C118). Verify P2 in a fresh session via the access log.
9. **Judge position bias** (F5): any new pairwise judgment must judge both orders, or use absolute per-arm labels as in ICU.
10. **Ollama Cloud limits:** consolidation spends 82–121 LLM calls/night. If the 500 is quota or billing, follow the quota rule (schedule after reset). If the error says payment/billing, tell the user with the URL. **[H]** until M0.

## 2.10 What NOT to do (and the number that closed it)

| Don't | Closed by |
|---|---|
| Use SQLite or a second store for anything | Product rule; the spec-06/07 design rejected it; C-row history |
| Re-propose the lexical concept graph as a retrieval lane (RRF third lane, query expansion) | C48 6.9%; G1 2.19–2.38% vs a 10-pt bar; G2 ratio 0.10 vs 2; Stage-7 2.79 vs 10 pts |
| Wire entity-graph context into ranking | G5 +0.44 < +0.50 (C112). Even an order-balanced re-judge would only license context, not ranking |
| Append expansion terms to the query string and re-embed | C48 mechanism: it drags the vector toward the centroid |
| Mine `workspace/activity` as eval labels | C52: 28/32 byte-identical internal prompts |
| AND-first BM25 matching | C53 fix-b: 7.6%→7.7%, no change |
| LLM re-score of every item | "The 3,800 mistake": 3,800 conflicts, 0 validated |
| Salvage truncated LLM JSON | spec-02 knowledge-loss regression |
| Compare rankings byte-for-byte across restarts | C111: not stable; compare set identity in-process |
| Enable the eviction sweep | E2: up to 5,949/6,350 chars discarded; C77 open |
| Invest more in synthesis-by-lexical-cluster | 2026-09-25: 5 written, generic; then nightly failures |
| Raise the no-loss threshold to stay green | It is the knowledge-preservation instrument (headroom 0.0087) |

## 2.11 Questions that need the user's decision

1. **Tonight's run: drop `synthesise` from the nightly OPTS until M0 explains the 500?** *Recommend yes.* Cost: synthesis pauses. It has produced 5 low-value items total.
2. **Where should the hook look: `workspace` only, or all topics?** *Recommend: measure first (M5), then query all topics with k=3 if ≥15% of the best items sit outside.* Cost: some off-topic hits.
3. **Should the per-tool-call ledger stay in amem?** *Recommend: move it to a local JSONL on the Hermes host, or a non-global `hermes-activity` topic.* Cost: none to knowledge. The audit trail is preserved.
4. **Held conflict plans (249, unread): TTL-archive, weekly digest, or stop generating?** *Recommend: stop persisting `false_positive` plans and send a weekly digest of the rest.* Saves LLM calls and 20% of the store.
5. **Graph block: shrink it now (P2 caps) or leave it until M2?** *Recommend shrinking now to ≤25% of the budget.* It is reversible via env. The current size is unmeasured anyway.
6. **C77 fix: append-only ARCHIVE `(key, archived_at)`, or refuse re-archive?** *Recommend append-only* (the register's own lean: nothing reads ARCHIVE yet).
7. **Should the injected header keep citing +0.44?** *Recommend replacing it with the M2/M3 result once measured.* Until then keep it, but say "measured on a different configuration".

---

# PART 3 — THE EVERYDAY-LIFE PROOF

## 3.1 What is observable today (verified)

| What | Command | What you see now |
|---|---|---|
| Every memory access, including zero hits | `tail -f ~/.hermes/state/amem-access.log` | `2026-09-28T02:17:12Z items=3 graph=6e/5r chars=2634 1069ms q="lets use claude and opus…"` (4 lines since the log started 2026-09-27 20:53) |
| The same, live on screen | `hermes chat -v` | `[amem] items=3 graph=6e/5r chars=… ms q=…` on stderr |
| Did the hook fire during a real call? | `tail ~/.hermes/state/amem-hook-firings.log` | 18 firings since 2026-09-27 20:26; several are tests (`ledger-check`, `indicator-test2`) |
| Did the runtime invoke it at all? | `tail ~/.hermes/state/hook-invocations.log` | 17 invocations |
| What amem holds, by topic (read-only) | `curl -s http://192.0.2.10:7420/v1/memory/workspace/catalog \| jq '.entries\|length'` | 503 visible to the hook (of 1224) |
| Is amem up, and which build? | `curl -s http://192.0.2.10:7420/v1/health \| jq '.build.build_id,.store.live_items,.flags'` | `0.1.0+deb7dd4`, 1224, `entity_graph_enabled:true` |
| Did last night's maintenance work? | `ssh user@host tail -3 ~/.local/state/amem/consolidation-summary.log` | **`ERROR: consolidate HTTP 500`** (2026-09-27) |
| Trends | `ssh user@host '~/.local/bin/amem metrics --report'` | gate rate rising toward 0.17 |
| Daily brief | `deploy/cron/amem-daily-status.sh` | three-line consolidation/backup facts |
| What the model stored or searched | `sqlite3 "file:$HOME/.hermes/state.db?mode=ro" "select date(timestamp,'unixepoch'), count(*) from messages where tool_name like '%agent_memory__store%' group by 1"` | 7 stores on 09-27 (54 on 09-17) |

## 3.2 The daily loop: what makes each step work, and what breaks it today

| Step | What should happen | The artefact that makes it work | What breaks it today |
|---|---|---|---|
| **Task start (recall)** | Relevant past findings appear in the first model call | pre hook + search | 140-char snippets; `workspace` only; bookkeeping in the top 3; ~1 s per call; the gate searches k=5 but its results never reach the model |
| **During work** | The model gets past facts without asking, and can pull the full item when a snippet is promising | hook on every call; MCP `search_memory` | The same retrieval repeats on every call of a turn; no `get_item` tool, so there is no "open the full item" path; explicit searches are rare (0–27/day) |
| **Task end (store)** | Durable findings are stored as typed, titled, dated items in the right topic | MCP `store_insight`; session-end hook | The heartbeat stores no substance (premise 5); deliberate stores are falling (54 → 7/day); no nudge to store; there is a storage schema, but it is not enforced |
| **Overnight** | Merge duplicates, type, re-score, archive the stale, synthesise | 05:00 consolidation | **Failing (500) for 2 nights**; merges spent on bookkeeping; synthesis generic |
| **Next morning** | You see what changed, and whether memory helped yesterday | daily-status script, metrics report | No "memory helped" signal at all; failures visible only if you go and look |

## 3.3 Visible daily metrics (readable in under a minute)

1. **Accesses/day and zero-hit rate.** `awk` over `amem-access.log` (count lines; count `items=0`). Available today.
2. **Content share of what was injected.** `item_chars / chars`. Needs P5's extra fields in the access log. Today's estimate is about 30%; the P2 target is ≥75%.
3. **Knowledge vs bookkeeping written per day.**
   - Deliberate: `state.db` count of MCP `store_insight`/`upsert` per day.
   - Bookkeeping: count of `workspace/activity*` keys dated today in the catalog.
   - Target: a rising deliberate count and a falling bookkeeping share.
4. **Echo rate.** The share of turns whose final answer cites an injected key or term (P5 + `state.db`). This is the everyday "did memory change an answer" number.

Put 1–4 plus "last night's consolidation: OK/ERROR" into `amem-daily-status.sh` output. The script already exists and already reaches a human; it needs 4 more lines.

## 3.4 The fastest demonstrable win

| Candidate | Time to visible effect | Code? | Verdict |
|---|---|---|---|
| **P2 hook change: 600-char items + a capped graph block + skip housekeeping calls** | Hours: visible in the next `hermes chat -v` and the access log | Hook script only, outside the repo | **Pick this.** It is what the model actually reads. Back up the hook first (`cp` to `.bak-<ts>`, the same pattern as the existing backups); keep the env kill switch; confirm in a **fresh** session (C118) |
| Fix consolidation visibility (P1b: keep the error body) | Tomorrow morning | Script only | Do it the same day. It is the second-fastest win and prevents another blind night |
| Daily metrics lines in `amem-daily-status.sh` | 1 day | Script | Next |
| Topic scope | Needs M5 first | — | Later |

**How to see it:** before and after the change, run the same three real prompts in a fresh `hermes chat -v` session. Compare the injected block: 3 headlines vs 3 readable findings with their dates. Compare the access-log `chars` split. Then M1 makes it a number.

## 3.5 What "improved" means observably

**(a) Assistant mode (projects and errands)**

| Better looks like | Artefact to measure it from (all exist today) |
|---|---|
| Fewer repeated questions to the user about facts already stored (device IPs, account decisions, prior diagnoses such as the Foca-Rec battery test) | `state.db`: user messages that restate a fact present in amem (judged sample, monthly) |
| Fewer wrong assumptions | `misleading` rate in ICU |
| Less time to orient | Turns until the first productive tool call (`state.db` timestamps), A vs B weeks |
| Continuity across days | Echo rate of items older than 3 days |

**(b) Implementation mode (specs with coding agents)**

| Better looks like | Artefact |
|---|---|
| No re-derivation of measured negatives (C48, sqlite, AND-first) | Register + transcripts: proposals that the register closes, per week (should trend to 0) |
| Fewer "stale doc" mistakes | The HANDOFF/INDEX-style staleness this report found; count doc-vs-prod contradictions caught by P3's drift check |
| Faster orientation in a repo | Tool calls before the first edit in a session (Claude Code transcripts / `state.db`) |
| Findings actually stored at the end of work | `store_insight` count per completed task (from the ledger and `state.db`) |

---

## Q7 — The smallest set of changes, in order, each with its gate and expected effect

**The honest answer is to measure and restore first, then change one thing.**

| Order | Change | Gate | Expected effect |
|---|---|---|---|
| 0 | **M0**: reproduce the consolidation 500 on a backup copy (spare port), with and without `synthesise` | Error body captured; bisected OPTS succeed | The root cause is known |
| 1 | **P1(b)+(c)**: the cron keeps the error body; health failures reach the daily brief. **Decision 1** (drop `synthesise` tonight) | Selfcheck scripts pass; the next morning's summary has counters | The nightly job runs again; failures become visible |
| 2 | **M1/M4/M5 baseline**: the ICU harness on 40 real turns against the current hook (arm A only) | Frozen sample; agreement check | The first real utility number |
| 3 | **P2**: the hook injection policy | M1: +10 pts useful-hit, misleading ≤ +2 | The model sees content; ~1 s saved on repeat calls |
| 4 | **P3 + P4**: reproducible deploy plus health freshness (repo) | `cargo xtask ci` green; drift check covers unit env and features | No silent lane loss; drift visible |
| 5 | **P6** (decisions 3–4): bookkeeping scope, held-plan TTL | M4: bookkeeping ≤ 5% of the top 3 | Top-3 slots go to knowledge |
| 6 | **M2/M3**, then set the graph default | pre-registered in §2.8 | The graph earns or loses its budget on evidence |
| 7 | **P7** (C77/C75), **P10**, **P9**, **P11** | archive census invariant; the production-feature matrix leg | Knowledge rule restored; gates see production |

**Ranked proposals:** P1 > P2 > P3 > P6 > P4 > P5 > P7 > P10 > P9 > P11 > P8 > P12.

**The single next action:** run **M0**. Copy the latest backup (`amem-weekly-20260927T202344Z`) into `_tmp/`. Serve it with the deployed build on a spare port. `POST /v1/memory/consolidate` with the production OPTS, and capture the error body. Then repeat with `"synthesise":false`.
- **Cost:** about 15–30 minutes of wall time, and 100–120 Ollama Cloud calls per run (nemotron-3-nano:30b-cloud). Nothing touches production.
- **Gate:** the error text is captured and explains the 500, and the bisected OPTS complete with HTTP 200 on the copy. Only then change the live cron OPTS (decision 1).
- **Delegation note** (per the model policy): M0 and M1 are verification runs driven by an explicit checklist, so they go to Sonnet with `model: "sonnet"`. Opus judges the result.

## NOT COVERED

| Item | Reason |
|---|---|
| Exact cause of the HTTP 500 | Evidence discarded by design; requires M0 (a mutating run on a copy, not allowed in plan mode) |
| Live retrieval quality on real queries | `search` writes USAGE; not called against production. It needs the M1/M4 replay on a copy |
| `crates/core/benches/memory_benches.rs` performance numbers | Not run (plan mode; build discipline) |
| Line-by-line review of `llm/mod.rs`, `consolidate.rs` internals beyond the traced steps | Covered by explorer A at step level; not independently line-read by me |
| Hermes internals (`~/.hermes/hermes-agent/`) beyond the hooks, config and `state.db` counts | Out of the amem codebase scope |
| Other workspaces' consumers of amem (Claude Code / pi sessions) | Not inventoried; the §2.4 harness extends to them |
| Full C1–C119 verbatim | Only the amem-relevant rows were quoted (C48, C53, C55, C63, C75, C77, C78, C79, C82, C109–C119); the rest were summarised by explorer C |
