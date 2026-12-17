<!-- Filed 2026-12-17T20:40:40Z from an Opus plan-mode analysis run.
     Produced by: Claude Code + claude-opus-5-5, plan mode, READ-ONLY (no project writes).
     Brief: /projects/_tmp/amem-context-quality-review-20261217/brief-context-quality-paper.md
     Repo HEAD at analysis time: f4d1e2a (tree: 1 changed paths)
     Run: session dd22c20a-3be8-4718-a3ff-0d9b80668a5f, stop_reason end_turn, turns 75, cost $5.353915399999998

     STATUS: NOT a spec and NOT a plan of record. Nothing in this document is authorised work.
     Every proposal needs its own pre-registered gate before implementation, and any idea previously
     closed by a measurement stays closed until a NEW measurement reopens it.

     Anything marked "asserted-from-memory" is NOT verified — treat it as a lead, not a fact. -->

# amem — the best possible injected context: quality, performance, codebase insertion, paper candidates

**Analysis only** (plan mode, read-only). Repo HEAD `f4d1e2a` (live build `0.1.0+f4d1e2a`), measured 2026-12-17 ~20:30 UTC.
Private addresses are written as `<amem-url>` / `<host>`. Every number carries its source. **(M)** means I measured it in this run. **(R)** means it comes from the record (doc or AMEM key). **(E)** means an estimate, with the measurement that would settle it named.

## Context

The operator asked for a deep analysis of how amem delivers the best possible information into agent requests. That covers content quality, performance, codebase insertion, internet and AMEM research, and paper-oriented innovations. The closest prior work is `docs/ops/CONTEXT-OPTIMIZATION-GAPS-2026-12-17.md` (OPT-1..10) and the 2026-12-16 Opus review (F12/O7/O8/M5). This report measures the **payload that actually reaches the model**, which no prior document did. It finds that the dominant defects are upstream of the graph work: the query is formed badly and recency dominates ranking. It then ranks changes, experiments and paper candidates.

**Disclosure of measurement side effects.** amem's "read-only" GETs are not side-effect-free:
- `GET …/items/*key` records a **read**, which moves the item's decay clock (`crates/core/src/memory_parts/part04.rs:182-189`).
- Search records **surfaced** counters (`part04.rs:133-136`).

This run issued about 21 item GETs and about 140 searches. As a result, some of the items I read now rank higher; this is observed in §2, D3. Nothing else was written.

---

## 0. Headline verdicts

1. **The top quality defect: the query is vacuous half the time.** The hook searches with the raw user message (`agent-memory-pre.sh:264`).
   - Over 30 days, 47.5 % of injections were for messages of ≤ 2 tokens or background-process notices (M: access log). Examples: "continue", "prossiga", "IMPORTANT Background process … completed".
   - Those queries retrieve the agent's own telemetry.
   - *sev: blocker, confidence: high.*
2. **Telemetry fills the injected slots.** I replayed 40 random distinct real queries from the last 30 days through the hook's own call (`search k=3`) (M):
   - 60.8 % of injected items were `workspace/activity/*` telemetry rows (73/120);
   - 19/40 result sets were **all** telemetry;
   - the top-1 item was telemetry in 23/40.
   - One result is self-referential: a gate row recording "Queried agent-memory with … ('prossiga')" is retrieved by the query "prossiga".
   - *sev: blocker, confidence: high.*
3. **Root cause (structural): recency dominates relevance.** The final score is RRF × decay (`part04.rs:117-121`).
   - With RRF k=60 and two lanes, fused scores across the candidate pool differ by at most about 2.6× (2/61 vs 1/80).
   - The decay multiplier spans 0.1–1.0, a factor of 10 (`search_parts/part01.rs:114-124`).
   - Telemetry is written on every tool call and is Global-scoped, so it is always the freshest candidate.
   - *sev: major, confidence: high (arithmetic from code plus the observed rank jump in D3).*
4. **The graph block's disclosed number is the wrong number.**
   - The header and the brief cite **+0.44**. That reading was superseded on 2026-09-29 by an order-balanced re-run:
     - the single-order judge had a **+0.675 slot-B bias**, larger than the effect;
     - order-averaged CLEAN gain is **+0.375** (n=36, 11W/3L/22T; sign test p≈0.057, computed) (R: `docs/04-development/2026-09-29-g5-order-averaged-verdict.md`).
   - Both numbers judged a *different* block: a ~12 kB describe-only graph context on a 1 203-item store at 99.7 % coverage.
   - The block injected today is the 1-hop **lane items** block (≤ 900 chars). Its judged arm `lane-h1` measured **+0.075 (4W/6L/30T)** (R: AMEM `amem/findings/graph-rag-intervention-2026-09-29-to-10-03`).
   - *sev: major, confidence: high.*
5. **Performance: the server is not the cost; the hook is.**
   - Server routes answer in about 7 ms even on novel queries (M: search 7.2 ms, graph-lane 8.3 ms, graph-context 7.0 ms medians).
   - The hook's own timer reads median **1.83 s** per user turn over the last 24 h, and 1.32 s without a graph block over 30 days (M). Over 7 days, p90 was 7.6 s and max 14.7 s.
   - `HOOKS.md:74` claims 80–190 ms.
   - *sev: major, confidence: high for the gap; medium for the cause (§3).*
6. **The token cost compounds.**
   - Hermes appends the injection to the user message and **replays it in every later request of the session**, for prefix-cache stability (`~/.hermes/hermes-agent/agent/turn_context.py:128-138`, "what turn N sends is what turn N+1 replays").
   - So each injection's ~730 tokens are paid on every later request of the session: from the prompt cache once cached, as fresh input whenever the prefix misses.
   - No session-level dedupe exists.
   - Net token savings remain unmeasured (OPT-1), so no savings claim is supportable today.
7. **Codebase insertion: the code graph is good on paper and empty in production.**
   - Callers recall reached **1.000 (61/61)** after extractor v3 on a 27-symbol sample (R: `F15-CODE-GRAPH-RECONCILIATION-2026-12-15.md` §3).
   - Live `/v1/code/<repo>/files` returns `{}` for every repo I probed: amem, demo-repo, laya-rs, efr32mg24-rs, hermes-agent, orki (M).
   - The top opportunity is **event-triggered impact notes plus pull tools**, never per-turn push (§4).
8. **The pull path is degraded.** Three MCP tools (`get_item`, `delete_item`, `related_memory`) are compiled but **never registered**: their `impl` block has no `#[tool_router]` (`crates/mcp/src/tools_parts/part04.rs:1-66`). Live `tools/list` returns 16 tools; `docs/ops/MCP.md:36` says 19. A pull agent cannot fetch a full item by key. *sev: major, confidence: high.*
9. **Top paper candidate:** "What a deployed push-memory actually injects", an empirical deployment study with an A/B. It covers vacuous queries, telemetry echo and recency dominance, measured on the deployment distribution rather than curated questions. **Second candidate:** pre-registered, order-balanced judged gates for context-lane decisions (the G5 history as a methodological case, with power analysis).
10. **Evaluation distribution ≠ deployment distribution.**
    - On the curated 24-question gold set, telemetry takes 25 % of top-3 slots but displaces **no** gold item: gold@3 is 11/24 with or without filtering (M).
    - On real traffic, telemetry takes 60.8 %.
    - The gold set is clean prose questions; the traffic is "prossiga".
    - Every prior quality verdict was taken on the former.

---

## 1. What reaches the model today

### 1.1 The push path (Hermes only)

| step | what happens | evidence |
|---|---|---|
| trigger | Hermes `pre_llm_call` fires **once per user turn**, not before every model call. Its context is appended to the **user message**, not the system prompt. | `~/.hermes/hermes-agent/agent/turn_context.py:967-1030`; `hermes_cli/observability/shared_metrics_efficiency.py:99` ("a turn a user message started (pre_llm_call)") |
| persistence | Injected bytes are stamped into an `api_content` sidecar and **replayed on every later request** | `turn_context.py:128-138, 1154-1170` |
| hook budget | Hermes hook timeout is 15 s | `~/.hermes/config.yaml:132-133` |
| skips | empty message; exact-equality housekeeping list plus captured Hermes review prompts | `agent-memory-pre.sh:170-261` |
| query | **raw user message**, sanitised to `[[:alnum:]_]{2,}`, capped at 40 tokens (retries with 15 and 5) | `:264, :299-325` |
| search | `GET /v1/memory/workspace/search?k=3`. The **topic is hard-coded to `workspace`**. 3 attempts × 3 s, with `sleep 1` between attempts. | `:331-343` |
| item render | `  - <key> [<date> <type:tag>]: <content word-truncated to 600 chars>` | `:363-382` |
| header | `[agent-memory insights (from <amem-url>)]`. This puts the private service URL into every prompt sent to the model provider. | `:386` |
| graph lane | `GET …/graph-lane?k=4&exclude_keys=<the 3 search keys>`. It drops `amem-hold/*` and "WITHHELD CONFLICT PLAN" items and renders each item as `* <content[0:220]> [via <entities>] (<key>)`. Capped at 900 chars on a line boundary. | `:405-437` |
| relations | a second call, `GET …/graph-context?k=6`, adds `relation: A -> B <desc[0:90]>`. This is now redundant, because `/graph-lane` itself returns `relations` (`crates/server/src/routes/graph_lane.rs` `GraphLaneResponse.relations`). | `:444-473` |
| graph cap | `GRAPH_CHARS = min(900, MAX_CTX/4 = 1000)` = **900** (not 1 600; the comment at `:29` is stale) | `:90-101` |
| graph header | 4 lines stating "+0.44 … against a +0.50 bar. Disable: AGENT_MEMORY_GRAPH_IN_CONTEXT=0" | `:511-515` |
| total cap | `MAX_CTX=4000` by character slice. Never hit: the max observed was 3 873 (M). | `:519-521` |
| failure modes | no HTTP status → injects "UNREACHABLE — HALT and ask …"; 4xx/5xx → injects nothing; graph failures fail open | `:345-356` |

**Live vs versioned drift.** `deploy/hermes/agent-memory-pre.sh` lacks the bearer-token block that the live hook has (live `:77-85`). The repo copy would fail the day auth becomes mandatory.

### 1.2 Measured composition (M, `~/.hermes/state/amem-access.log` and `amem-hook-firings.log`)

| window (to 2026-12-17T20:30Z) | injections | mean chars | graph block present | hook latency median / p90 / max |
|---|---|---|---|---|
| 24 h | 52 (53 in the firings log) | 2 920 (item 1 764 + graph 730) | 92 % | 1.83 s / 2.05 s / 2.36 s |
| 7 d | 624 | 2 097 | 32.6 % | 1.76 s / **7.6 s** / 14.7 s |
| 30 d | 3 930 (282 housekeeping skips) | 1 725 | **5.4 %** | 1.34 s / 2.0 s / 14.8 s |
| since 2026-09-27 | 10 283 (2 045 skips) | 2 056 | 39.1 % | 1.42 s / 2.18 s / **25.2 s** |

- The most frequent 30-day queries were background-process notices (217), the disk-janitor prompt (209), "prossiga" (102), "continue" (80), "status" (31), and the cron preamble (22).
- 23.7 % of 30-day injections repeat an earlier query string verbatim.
- In the last 3 000 firings there were 85 consecutive same-task, same-size injections, a proxy for identical blocks.

### 1.3 The pull path (all other agents)

- MCP streamable HTTP on the same port.
- **16 live tools** (M: `tools/list`): catalog_memory, code_facts, code_files, code_purge, consolidate_memory, graph_context, graph_lane, graph_node, graph_path, graph_stats, graph_topics, health_check, retrieve_by_tag, search_memory, store_insight, upsert_insight.
- `get_item`, `delete_item` and `related_memory` exist in source but are unregistered (§0.8).
- `initialize` returns **no `instructions`** field, so a new agent gets no usage guidance (OPT-5 is still open).
- The AMEM intervention record found **0 spontaneous graph calls in 2 clean runs**, because pre-injected items pre-empt the tool (R: `amem/findings/graph-rag-intervention-2026-09-29-to-10-03`).
- Pull without push has no measured uptake.

---

## 2. Content-quality assessment

### 2.1 Quality model (what "best possible" means, each with a metric)

| dimension | metric (per firing, aggregated) | today |
|---|---|---|
| relevance | gold@3 on the hook path, gold set and traffic-drawn set | 11/24 gold (M); traffic unmeasured (no labels) |
| query adequacy | share of firings whose query has ≥ 3 content tokens not in a boilerplate list | ≈ 52 % (M, 30 d) |
| knowledge purity | telemetry share of injected items | **60.8 %** (M, n=40 queries) |
| novelty | injected keys not already injected earlier in the same session | unmeasured; keys are not logged |
| novelty vs base (graph) | lane items not in base search | 92 % (R: AMEM intervention, 48 items) |
| provenance and freshness | item shows key, date and type | key 100 %; date and type only when tags exist; telemetry rows have no `type:` |
| coverage | knowledge items with entities | 1 446 / 4 047 = 35.7 % (M: `/v1/graph/stats`) |
| actionability | item names a file, key or decision | unmeasured |
| measured utility | judged gain of each block | search block: **never judged against no-injection**; graph-context +0.375; lane block +0.075 |
| cost | chars per firing × remaining session requests (replay) | 2 920 chars in the last 24 h; replay multiplier unmeasured |

**"Best possible", as a measurable target to pre-register:**
- telemetry share of injected items = 0;
- ≥ 90 % of low-content turns produce no new block (skip, or reuse the task query);
- repeated-key rate within a session ≤ 10 %;
- hook-path gold@3 ≥ 16/24 on a repaired set (dead keys replaced) and ≥ 2/3 on a traffic-drawn set (§3.3);
- a block is injected only if its own judged arm passed its bar;
- mean injected chars per user turn down ≥ 40 % with no judged drop.

### 2.2 Defects (ranked)

| id | defect | evidence | sev | conf |
|---|---|---|---|---|
| **D1** | **Vacuous queries.** The raw user message is the query, so continuations, notices and cron preambles search for "continue" and similar words. | 47.5 % low-content (M, 30 d); `agent-memory-pre.sh:264`. The per-task query file the gate uses already exists (`:276-281`) but is overwritten by each new turn, "prossiga" included. | blocker | high |
| **D2** | **Telemetry echo.** Global-scoped `workspace/activity/{ledger,gate}` rows win the slots: 600-char snippets of shell commands the agent just ran, which are already in its context, and gate rows that quote prior queries. | 60.8 % of slots, 47.5 % all-telemetry, top-1 in 57.5 % (M); sample row `workspace/activity/ledger/20261217/…`: `scope: global`, tags `[hermes, ledger, task, terminal]`, no `type:`. No class filter in `retrieve_semantic` (`part04.rs:96-109`). Already known server-side as F12/O7/O8, open and gated on M5 (`REVIEW-TRACKING-2026-12-16.md:34,59-60`). | blocker | high |
| **D3** | **Recency dominance plus read feedback.** Decay (0.1–1.0) outweighs RRF (≤ 2.6× spread). A single GET promotes an item. | Code arithmetic (`part04.rs:117-121`, `search_parts/part01.rs:47-52,114-124`). Observed in this run: gold items absent from top-10 ranked **#1** on the identical query right after I fetched them by key (`pi-usage/diagnosis/…`, `cc0452-…`, `hermes/tv/…`). | major | high |
| **D4** | **Topic blindness.** The hook searches topic `workspace`. Topic-scoped items of other topics are invisible. | 5/24 gold items are `scope: topic` in `hermes` or `amem` and were absent from the workspace top-10 (M). The share of all knowledge that is topic-scoped is unmeasured (catalog has no scope field). | major | high (mechanism) / medium (size) |
| **D5** | **Graph block mislabelled and of unproven value.** The header cites +0.44 for a different intervention. The current block's arm is +0.075 with more losses than wins (4W/6L). Its structural novelty (92 % incremental) has not converted into judged utility. A competition effect is plausible: arXiv 2611.04169 shows same-format rival statements cut retrieval accuracy to 0.16–0.33 while neutral filler is free. | §0.4 sources | major | high |
| **D6** | **Cross-turn duplication.** Blocks are replayed in history and also re-injected. There is no dedupe and no record of which keys were injected. | 23.7 % repeated queries; 85 consecutive same-size firings (M). Hermes replay (`turn_context.py:128-138`). | major | medium. *Settle:* log injected keys per firing and compute the per-session repeat rate. |
| **D7** | **No consumption signal.** The logs record sizes, not keys, so utility per item is unknowable. | `note()` fields at `agent-memory-pre.sh:47-53`; MEASUREMENT-HARNESS.md "premise that had to be discarded" | major | high |
| **D8** | **Gold set rot and representativeness.** 3/24 gold keys return 404 (`hermes-host-optimization/fix/laguna-131k-context`, `…/validation/laguna-not-agentic-coder`, `…/validation/benchmark-corrected`). All questions are curated prose. | (M) | minor | high |
| **D9** | **Formatting waste.** 64-hex task ids in telemetry snippets; private URL in two headers; relations need a second HTTP call. | `:386,:511`; sample row | minor | high |

**Single biggest quality defect:** D1+D2 together, the vacuous query meeting always-fresh telemetry. It decides what fills the 3 slots on about half of all turns, and no amount of graph or ranking work changes that. It is also cheap to fix at the hook, without touching server ranking.

---

## 3. Performance and token economics

### 3.1 Latency

- **Server:** search 7.2 ms, graph-lane 8.3 ms, graph-context 7.0 ms (M: medians over 40 queries; a novel nonsense query gave 8.6 / 7.0 / 3.7 ms). This is consistent with the 2026-12-15 figures (R: `AMEM-PERFORMANCE-ANALYSIS-2026-12-15.md`). Storage-engine replacement stays rejected.
- **Hook:** median 1.32 s without a graph block and 1.92 s with one (M: 30 d, n=3 669 / 193). Three HTTP calls cost about 25 ms, so ≥ 95 % of the time is hook-local. *Hypothesis (E):*
  - Hermes passes the full `conversation_history` in the stdin payload (`turn_context.py:979-991`);
  - the hook re-serialises it 5× through `printf | jq` (`agent-memory-pre.sh:104-111`);
  - it also normalises two fixture prompts of about 15 kB per call (`:196-249`).
  - *Settle:* run the hook in a scratch `$HOME` with `PS4='+$EPOCHREALTIME '` and `bash -x` on a captured 1 MB payload; attribute time per line.
- **Tail:** p90 7.6 s over 7 days and a 25.2 s max. The max is larger than the 15 s Hermes timeout, so at least one firing was killed or blocked. The worst case by construction is 3×3 s plus 2×1 s for search, plus 2×3 s for graph, about 17 s. This overlaps OPT-7, consolidation contention on store-backed search.
- **Risk for MCP pull agents:** low per-call latency, but `search_memory` goes through the same store and contends during consolidation (OPT-7). Graph tools use the in-memory snapshot.

### 3.2 Token economics (what must be counted)

The cost of injection *i* in a session is
`T_i × (1 + R_i)`
where `R_i` is the number of later requests in the session. Those replays are billed at the provider's cache-read rate when the prefix is cached, and at the full rate when it is not. Prompt-caching mis-integration is common in agent frameworks: arXiv 2610.34817, a study of 120 PRs across 10 agent systems.

- For the session with 44 firings in the last 24 h, the resident injected text by session end is about 44 × 2 920 chars ≈ 128 k chars ≈ 32 k tokens before compaction (E, chars/4).
- *Settle:* Hermes already accumulates per-turn token use (`TurnCost.add_call`, `shared_metrics_efficiency.py:97-113`). Export input, cached-input and output tokens per request with the task id.

### 3.3 Measurement protocol (pre-register before any injection change)

**M0, instrumentation first (decision, no behaviour change):**
- Log per firing: `qclass` (low-content / task / notice), `keys=` (injected item keys), `tel_slots=`, step timings, and a hashed task id.
- Export Hermes per-request token usage with the task id.
- Add an amem eval header (e.g. `X-Amem-No-Track: 1`) that suppresses `note_read` / `note_surfaced`. Without it, every measurement perturbs ranking (D3).
- **Retain raw judge readings permanently.** The G5 re-run's raw readings no longer exist (`/projects/_tmp/g5-rerun/` holds only empty `grade-logs/`, `smoke-logs/`) (M), so +0.375 cannot be recomputed.

**A/B arms** (paired by task, arm order randomised, ≥ 3 replicates per task × arm for model variance):

| arm | injection |
|---|---|
| A0 | none |
| A1 | current search block only (`AGENT_MEMORY_GRAPH_IN_CONTEXT=0`) |
| A2 | current search + graph (production today) |
| A3 | "fixed" search block: task-anchored query, telemetry excluded, session dedupe, topic-agnostic |
| A4 | **token-matched irrelevant filler** at A2's size. This control separates "content" from "tokens"; it follows arXiv 2610.27714, which found published memory gains uninterpretable without it. |

**Task set:**
- 30 replayable tasks drawn from real sessions, with a mechanical checker (file state, test result, or an exact fact);
- plus the gold set repaired and extended to ≥ 40 questions (R0). Draw ≥ 40 % of the questions from real low-content contexts, i.e. a task's first message plus a later "continue".

**Metrics:** task success, tool calls, user turns, wall time, uncached/cached input tokens, output tokens, spontaneous memory-tool calls.

**Bars (pre-register):**

| comparison | bar |
|---|---|
| A3 vs A2 | success non-inferior (≥ −1 of 30) **and** input tokens −15 % |
| A1 vs A0 | push must earn its place: success +2 of 30, **or** tool calls −20 % |
| A2 vs A1 | graph block kept on by default only if judged gain ≥ +0.50 **and** sign-test p < 0.05, order-averaged |
| A1/A2 vs A4 | content must beat filler; otherwise any "gain" is a length or format artefact |

**Power (E):** G5's 36 questions gave p≈0.057 at +0.375 with 61 % ties. Detecting +0.5 at 80 % power needs about 80 questions if the paired SD is about 1.6. That SD is an assumption, because the raw readings are lost. *Settle:* compute the SD from the first 20 paired readings of the new run, then fix n before continuing.

**Adaptive budgets (OPT-2):**
- *Defensible now:*
  - skip or reuse on low-content turns (a measured 47.5 % of the traffic distribution; literature on query-adaptive retrieval: Adaptive-RAG 2403.14403, Self-RAG 2310.11511, Mallen et al. 2212.10511);
  - per-session key dedupe. Earlier blocks remain in the replayed history, so dedupe loses no information by construction.
- *Not defensible yet:* a fused-score threshold. Fused scores are decay-dominated (D3) and not calibrated for relevance. Gate on query-term match counts instead.

---

## 4. Codebase insertion

**Facts:**
- The extractor is `syn`, Rust only, not tree-sitter (`crates/codeidx/src/lib.rs:1-8`).
- Identity is `repo:path::symbol` (`core/src/code_index.rs:1-8`).
- Warm re-index reparses 0 files and the write is a delta.
- Callers recall is 0.770 → 0.918 → 0.934 → **1.000** across extractor fixes, on 27 symbols and 61 callers, with demo-repo's graph as the reference (that reference is another tool, not ground truth) (R: F15 §3).
- Code symbols are in **no text index** (R: `CODE-GRAPH-PERFORMANCE-OPTIONS-2026-12-16.md` §1 "search" row).
- Node and path answer in 0.2 / 0.7 ms on the snapshot (brief, R).
- **No code facts live in production** for 6 probed repos (M).
- Open items from the record: F8 isolation (the wipe was fixed in `d6e4e50` per the re-review), NEED-010 (mentions not rebuilt on local `amem index`), F15 partial.

| option | token cost | staleness risk | evidence | verdict |
|---|---|---|---|---|
| a. code lane in the per-turn push | +300–900 chars every turn | high (no live index) | most turns are not code turns (D1 traffic); same-format competition (2611.04169) | **reject** |
| b. pull tools: `code_symbol_search`, `code_callers`, `code_impact(symbol\|path, depth)` | 0 until called | low (tree-digest check before answering) | exact graph, sub-ms; agents underuse pull tools (0 spontaneous calls) | **adopt** (cheap, safe) |
| c. session-start repo pack: module map, public API, top fan-in symbols, keyed by tree digest | ~1–2 k tokens **once** per session | low (digest mismatch triggers rebuild) | RepoGraph 2410.14684, CodexGraph 2408.03910, RepoCoder 2303.12570 show repo context helps | **experiment** |
| d. **event-triggered impact note**: after a write or patch tool call, the next turn gets "you changed `X`; callers outside this file: `Y` (n)" | ~200 chars, only on edit turns | low (computed from the just-edited tree) | callers recall 1.000 on the sample; directly actionable; ties to Agentless-style localisation (2407.01489) | **experiment (top opportunity)** |
| e. code as BM25 items | large | — | conflicts with the F7 design ("code makes no item") | reject; use a separate symbol index instead (gap J) |

**Recommendation:** the codebase is **not** a push-hook citizen. Use (b) plus (d), and (c) only behind its experiment. Hermes `post_tool_call` already exists, so a hook can compute (d) from the edited paths.

**Experiment ("code-context harness"):**
- Time-consistent snapshot protocol following arXiv 2611.17388: lock the graph at commit T0 and evaluate on post-T0 changes.
- About 30 real change tasks from the operator's own Rust repos, replayed.
- Arms: none / (b) / (b)+(d) / (b)+(c)+(d).
- Metrics: tests pass; **edits that break a caller outside the edited file** (the regression (d) targets); tool calls; tokens.
- Bar: (b)+(d) cuts caller-breaking regressions ≥ 30 % with tokens ≤ +5 %.
- Retrieval sub-claim: callers/impact recall against **rust-analyzer find-references** (ground truth, not demo-repo) on ≥ 200 symbols stratified by kind (fn / method / assoc-path / trait-impl / macro-arg), ≥ 0.95 per stratum. This also closes the F9-next `Type::assoc()` question.

---

## 5. Literature map

48 papers were verified by id through the arXiv API and OpenAlex (a Sonnet sub-agent verifying an anchor list). 13 more came from my own arXiv searches; 6 of those 13 are abstract-read and 7 title-screened. The full query log is in §9.3. **Literature-backed** claims are marked [L]; everything else in this report is an amem-specific measurement.

| theme | papers (id) | claim each supports or contradicts for amem |
|---|---|---|
| GraphRAG | Edge et al. 2404.16130; HippoRAG 2405.14831; LightRAG 2410.05779; survey 2408.08921; RAPTOR 2401.18059 | Graphs help *global/multi-hop sensemaking* [L]. amem's traffic and gold set are point lookups, the regime where they help least. |
| GraphRAG negative | RAG vs GraphRAG 2502.11371; GraphRAG-Bench 2506.05690; **Selective Forgetting 2608.28978** (KG memory does not beat flat vector on LongMemEval: F1 0.417 vs 0.468) | Consistent with G5 +0.375 and lane-h1 +0.075 [L]. amem's negative result is in line with the field, not an implementation failure. |
| Agent memory | MemGPT 2310.08560; Generative Agents 2304.03442; A-MEM 2502.12110; Mem0 2504.19413; Zep 2501.13956; Reflexion 2303.11366; survey 2404.13501 | Recency+importance+relevance scoring is standard (2304.03442). amem shows the multiplicative form lets recency swamp relevance (D3). Mem0 and Zep are the comparators for a systems paper. |
| Memory benchmarks | LongMemEval 2410.10813; LoCoMo 2402.17753; title-screened 2026 benches (EvoMemBench 2605.18421, MemSyco-Bench 2607.01071, MemoryDojo 2611.09721) | Benchmarks use curated questions. None measures the deployed push distribution (amem's 47.5 % vacuous queries): this is the gap P1 fills. |
| Controlled evaluation of injected memory | **2610.27714** (token-matched filler controls; memory gains uninterpretable without them) | Directly prescribes arm A4 [L]. |
| Repo-level code context | RepoCoder 2303.12570; RepoGraph 2410.14684; CodeRAG-Bench 2406.14497; SWE-bench 2310.06770; Agentless 2407.01489; CrossCodeEval 2310.11248; RepoBench 2306.03091; CodexGraph 2408.03910; **2611.17388** (time-consistent code-graph evaluation) | Repo/graph context helps code agents [L]. Evaluations must be time-consistent [L]. None studies event-triggered impact notes (P5's novelty, to be confirmed by a targeted search). |
| Context length, distraction, rot | Lost in the Middle 2307.03172; distracted by irrelevant context 2302.00093; RULER 2404.06654; **2611.04169** (competition, not length, drives loss); 2606.29718 (context rot in long-horizon search) | Telemetry rows are same-format rivals, so harm is predicted [L]. Shorter, cleaner blocks are favoured. |
| Compression and adaptive retrieval | LLMLingua 2310.05736; LongLLMLingua 2310.06839; RECOMP 2310.04408; Selective Context 2310.06201; Self-RAG 2310.11511; Adaptive-RAG 2403.14403; Mallen 2212.10511; 2404.19705, 2604.26649 (title-screened) | Supports gating and skipping injection by query type [L]. |
| Evaluation, judges, pre-registration | RAGAS 2309.15217; ARES 2311.09476; MT-Bench judge 2306.05685; not fair evaluators 2305.17926; **position bias 2406.07791**; bias-mitigation 2604.23178 and reliability ≠ validity 2606.19544 (title-screened); BEIR 2104.08663; pre-registration 2311.18807; Show your work 1909.03004; eRAG 2404.13781 | Position bias is documented [L]. amem's +0.675 slot bias is an instance. ARES's statistical calibration and pre-registration support P2. |
| Long context vs retrieval | 2310.03025; 2410.05983; LongBench 2308.14508; 2409.01666 | Retrieval stays useful, but more passages can hurt (hard negatives) [L]. |
| Caching cost | **2610.34817** | Replay and caching accounting is error-prone in agents [L], so token savings must be measured, not inferred. |
| IR classics | BM25 (DOI 10.1561/1500000019); RRF (DOI 10.1145/1571941.1572114) | RRF with k=60 compresses score spread by design, which is the root of D3 when multiplied by decay. |
| Security (title-screened) | MIND 2607.28103; MemoryDojo 2611.09721 | Memory injection is an attack surface. The echo loop (D2) is the benign form of poisoning-by-feedback. |

---

## 6. Innovation portfolio and paper candidates

Ranked by feasibility × novelty × value:

| rank | candidate | type | venue fit | feasibility | novelty | value |
|---|---|---|---|---|---|---|
| **1** | **P1: What a deployed push-memory injects: vacuous queries, telemetry echo and recency dominance** (absorbs P6) | empirical deployment study + fix + A/B | workshop on agents/memory at NeurIPS/ICLR, or EMNLP Industry / Findings short | high | medium-high | high |
| **2** | **P2: Pre-registered, order-balanced judged gates for context-lane decisions** | methodology / negative result | ICBINB workshop; ACL/EMNLP Findings short; eval workshops | high (re-run needed) | medium | high |
| 3 | P4: Label-free reachability probing for long-lived memory stores | method + benchmark correlation | SIGIR/CIKM short; ECIR reproducibility | high (public corpora) | medium | medium |
| 4 | P3: Entity-graph lanes for single-operator memory: novelty without utility | negative result | ICBINB; GraphRAG workshops | medium | low-medium | medium |
| 5 | P5: Event-triggered code impact notes for coding agents | system + experiment | ICSE/FSE NIER, ASE workshops, LLM4Code | medium-low | medium-high | high |
| 6 | P7: Adaptive push budgets under prompt-cache replay | empirical / cost | MLSys workshop; EMNLP Industry | medium (needs M0 + A/B) | medium | medium |
| 7 | P8: Multi-agent MCP memory access patterns | empirical | — | low (one push agent; 0 spontaneous pulls) | — | — |

**P1.**
- **Hypothesis:** in deployment, push-memory quality is limited by query formation and store hygiene, not by retrieval sophistication. Anchoring the query on the task, excluding telemetry and deduping beats the current pipeline on tokens with no success loss.
- **Novelty:** benchmarks (LongMemEval, LoCoMo, the 2026 benches) evaluate curated questions. The deployment-distribution mismatch, 47.5 % vacuous queries and 60.8 % telemetry slots against 25 % on curated questions, is not reported in the literature I found. D3's arithmetic (RRF × decay) is a general pitfall for Generative-Agents-style scoring.
- **Evidence already in hand:** 10 283 logged firings, the 40-query replay, the gold-set split, and the code arithmetic.
- **Missing:** M0 logging (keys), arms A0–A4, a traffic-drawn labelled set.
- **Falsifier:** A3 fails non-inferiority, or A1 does not beat A4 (filler).
- **Risk and privacy:** logs hold the operator's prompts, project names and third-party names. Publish aggregate statistics plus a **synthetic replay corpus** with the same query-class mix. Never publish raw keys or content. The operator consents as data subject; third parties named in items must be stripped.
- **Effort:** 2–3 weeks after M0.

**P2.**
- **Hypothesis:** single-order LLM-judge gates for context changes are dominated by position bias at the effect sizes that matter (+0.675 bias against a +0.44 effect). Order balancing plus pre-registered power changes ship decisions.
- **Novelty:** position bias is known (2306.05685, 2305.17926, 2406.07791). Applying it to *lane ship/no-ship decisions*, with a pre-registered bar (2311.18807) and a filler control (2610.27714), is a useful case study.
- **Evidence:** the G5 history (+0.44 → +0.375; slot bias +0.675 → −0.014) and lane-h1. Raw readings are lost, so the paper needs a fresh run with retention.
- **Experiment:** ≥ 80 questions, 2 orders, 2 judge models, a bootstrap CI, sign test, inter-judge agreement.
- **Falsifier:** order-averaged and single-order verdicts agree in ≥ 90 % of lane decisions across ≥ 3 lanes.
- **Venue:** negative-results or eval workshops.
- **Effort:** 1–2 weeks of judge budget. Watch the quota windows per CLAUDE.md.

**P4.**
- **Hypothesis:** item-self-derived probes, built from each item's rarest key and tag terms, predict labelled QA recall on long-term memory benchmarks.
- **Evidence:** mechanism-level findings (key not indexed, tags not indexed, OR-dilution; 11.7 % → 7.4 % → 7.1 %) (R: `MEASUREMENT-HARNESS.md`).
- **Missing:** correlation with LongMemEval/LoCoMo recall across ≥ 5 retriever configurations. Also, the live gate mixes ~91 % telemetry into its population (`server/src/job/no_loss_gate.rs` and `core/src/eval_parts/` have no class filter), so a knowledge-only split is needed.
- **Falsifier:** Spearman ρ < 0.6 between probe reachability and labelled recall.
- **Privacy:** none if run on public corpora.

**P3.**
- **Claim:** at 35–99 % coverage, entity-lane items are 92 % novel against base search yet judged ≈ 0 (+0.075) to +0.375.
- **Missing:** re-measure on the current store, plus a relations-only arm.
- **Literature:** consistent with 2502.11371, 2506.05690 and 2608.28978.
- Publishable only as a careful negative result.

**P5.**
- **Claim:** impact notes at edit time reduce caller-breaking regressions.
- **Novelty:** most repo-graph work is query-time (RepoGraph, CodexGraph). Needs the §4 harness.
- **Risk:** only Rust (syn) and a single operator. Use public Rust repos for external validity.

**Start with P1 and P2.** Both reuse instruments that exist or are a few lines away (access log, the order-parity script `specs/checks/17-order-parity.py`). Both need the same M0 logging and A/B scaffold that every other candidate depends on. Both produce a product decision even if the paper never ships.

---

## 7. Prioritised next changes

| # | change | evidence | expected effect | validating experiment | kind |
|---|---|---|---|---|---|
| 1 | **M0 instrumentation:** log `qclass`, `keys`, `tel_slots` and step timings per firing; export Hermes per-request tokens; add an amem no-track eval header; retain judge raw readings | D6, D7; G5 raw lost; this run's read side effects | makes every later claim measurable | none needed (no behaviour change); check that the new fields can read non-zero, per the DO-NOT-REPEAT 1.27 rule cited in the AMEM intervention record | decision |
| 2 | **Task-anchored query plus low-content gate:** for low-content messages, reuse the task's first informative query (already written to `$GATE_DIR/<task>.query` at `agent-memory-pre.sh:276-281`; stop overwriting it with "prossiga"), or skip when the block would repeat | D1: 47.5 % vacuous | about −40 % injected bytes; better items on continuations | A3 vs A2 (§3.3) | experiment, needs the bar |
| 3 | **Hook-side telemetry exclusion:** fetch k=10, drop `workspace/activity/*`, keep the top 3. This is an injection-policy change, not a ranking change, so it does not wait on M5. | D2: 60.8 % of slots; gold@3 unchanged at 11/24 with the filter (M), so no gold recall cost | `tel_slots=0` in the access log | included in A3; gold@3 non-inferior | decision, verified by M |
| 4 | **Fix the graph header and default:** cite +0.375 (graph-context) and +0.075 (lane-h1), not +0.44. Offer the operator the choice of default-off for the lane block pending a new arm. The graph-in-every-query directive was the user's product decision (2026-09-27), so this needs the operator. Drop the redundant `/graph-context` call (the lane returns `relations`). | D5 | honest header; about −730 chars per turn if off; −1 HTTP call | A2 vs A1 with filler control A4 | decision (operator) + experiment |
| 5 | **Register the 3 MCP tools** (`#[tool_router]` on the NEED-015 block, or move them into `tool_router_core`); add a test asserting `tools/list` matches `MCP.md`; add MCP `instructions` | §0.8 | pull agents can read full items | live `tools/list` = 19 | fix |
| 6 | **Topic-agnostic read in the hook:** derive the topic from cwd/project, or add a server "all visible" read scope | D4: 5/24 gold invisible | recover topic-scoped knowledge | hook-path gold@3 on the repaired set | experiment |
| 7 | **Measurement hygiene:** split the no-loss gate into knowledge vs telemetry populations; repair the gold set's 3 dead keys; extend to ≥ 40 questions with ≥ 40 % traffic-drawn (R0) | D8; gate population | gates measure knowledge, not telemetry | gate report shows both rates | decision |

**What NOT to do:**
- Do not raise `k` or `MAX_CTX` to "inject more". The competition result (2611.04169) and D2 predict harm.
- Do not put the code graph in the per-turn push.
- Do not tune RRF k or decay half-lives before M0 and the repaired gold set exist. That is a ranking change, gated on M5. D3's fix belongs there: a classed candidate pool or an additive rather than multiplicative recency term.
- Do not expand multi-hop: lane-h2 and lane-h3 were never judged, and candidates grow 74 → 221.
- Do not replace storage (closed by measurement).
- Do not claim token savings from character counts.
- Do not use single-order judges.
- Do not treat the curated gold set as representative of traffic.

---

## 8. Premises of the brief that are wrong or imprecise

| # | brief says | finding | evidence |
|---|---|---|---|
| 1 | hook injects "before every model call" | once per **user turn**, appended to the user message and replayed on later requests | `turn_context.py:967-1030, 128-138` |
| 2 | "1 600-char graph cap" | **900** (`GRAPH_CHARS` default; clamp at MAX_CTX/4). The hook comment and `HERMES-GRAPH-CONTEXT-HOOK.md` are stale. | `agent-memory-pre.sh:29 vs :93-101` |
| 3 | graph lane quality "+0.44" | superseded by order-averaged **+0.375** (2026-09-29). The block injected today corresponds to lane-h1 **+0.075**. | `docs/04-development/2026-09-29-g5-order-averaged-verdict.md`; AMEM intervention key |
| 4 | "115 injections, mean 2 778, graph 86 %" | window-dependent. Last 24 h: 53 firings, 2 923 chars, 92 %. 30 days: graph present in **5.4 %**. | access and firings logs (M) |
| 5 | coverage 35.7 % and freshness 2.7 % as two facts | same quantity, two denominators: 1 184/42 950 (all items) against knowledge-only | `QUEUE-MASTER.md:275`; `/v1/graph/stats` |
| 6 | 19 MCP tools | **16 live**; 3 compiled but unregistered | `tools/list` (M); `tools_parts/part04.rs:1` |
| 7 | callers recall 0.918 / 0.934 | latest is **1.000** (61/61, extractor v3), still on n=27 against a non-ground-truth reference | F15 §3 |
| 8 | "AST/tree-sitter" | `syn`, Rust only | `codeidx/src/lib.rs:1-8` |
| 9 | REST GETs are read-only | item GET records reads and moves decay clocks; search records surfacing | `part04.rs:133-136, 182-189` |
| 10 | code graph as an existing context source | empty in production for every probed repo | `/v1/code/<repo>/files` (M) |
| 11 | "3 s timeout" | 3 s per curl; worst case about 17 s; Hermes hook timeout 15 s; observed max 25.2 s | `:86, :321-343`; config.yaml |
| 12 | hook latency (`HOOKS.md` says 80–190 ms) | median 1.3–1.9 s | access log (M) |
| 13 | G5 is re-derivable | raw readings are gone | `/projects/_tmp/g5-rerun/` (M) |
| 14 | `live_items` 43 935 | 43 954 at probe time (drift, not error) | `/v1/graph/stats` (M) |

**Numbers to distrust, and how to re-take them:**
- Hook latency: the bash timer excludes process start. Re-take with the `$EPOCHREALTIME` trace.
- Every judged number: n=36, raw data lost. Re-run with retention, ≥ 80 questions, two orders.
- F15 recall: n=27 against another tool. Re-take against rust-analyzer on ≥ 200 stratified symbols.
- "Graph share" is a window artefact. Report it per day.
- My own 40-query telemetry figure: a single random seed, and queries truncated to 70 chars by the log. Re-take on full queries from M0 logs over 7 days.

---

## 9. Coverage

### 9.1 Docs (`docs/ops/` unless noted)

| file | coverage |
|---|---|
| CONTEXT-OPTIMIZATION-GAPS-2026-12-17 | read in full |
| MEASUREMENT-HARNESS | read in full |
| DEPLOY-ENTITY-GRAPH-LANE-2026-09-27 | read in full |
| `docs/04-development/2026-09-29-g5-order-averaged-verdict.md` (not in the brief; decisive) | read in full |
| GRAPH-LANE-GOLD-2026-12-16.jsonl | read; used in M |
| OPUS-REVIEW-codebase-2026-12-16 | structure + F12/O1/O7/O8/M5/W5 rows |
| OPUS-REVIEW-fullreview-plan-2026-12-16 | **byte-identical to the codebase review** (`cmp`) |
| OPUS-REVIEW-improvements-plan-2026-12-16 | identical to the codebase review for its first 56 171 bytes, plus Part 4 (headings read) |
| OPUS-REVIEW-rereview-2026-12-16 | headings + AMEM summary key |
| OPUS-REVIEW-graph-functional-2026-12-15 | headings, F8, hook ≈1.3 s row |
| F15-CODE-GRAPH-RECONCILIATION | §1–3 |
| CODE-GRAPH-PERFORMANCE-OPTIONS | headlines and ranked list |
| CONCEPT-GRAPH-EVAL-2026-12-16.txt | per-question rows |
| HERMES-GRAPH-CONTEXT-HOOK, HOOKS, MCP | targeted sections (caps, latency claim, tool list) |
| QUEUE-MASTER, REVIEW-TRACKING, PRODUCTION-READY-ROADMAP, OPERATOR-DECISIONS | grep for O7/O8/M5/R0/NEED-003/WP-3/WP-4/DEF-004 |
| AMEM-PERFORMANCE-ANALYSIS-2026-12-15 | grep only; superseded by my live latency measurement (consistent) |
| not covered (out of scope: install, topology, ops, history) | PRODUCTION-READINESS, DOCUMENTATION-REVIEW, CONFIG, AGENT-INTEGRATION, USING-AMEM, USING-AMEM-FROM-A-NEW-CONTAINER, CONCEPT-GRAPH, MEMORY-SYNTHESIS, KNOWLEDGE-PRESERVATION, OBSERVABILITY, WRITE-STAGE-TIMERS, OPS-017-WRITE-PATH, OPS-017-raw-timings, XTASK-AND-GATE, INSTALL-AND-SYSTEMD, SINGLE-PROCESS-TOPOLOGY, DISASTER-RECOVERY, SESSION-2026-09-28, F15-callers-*.json, LINE-LIMIT-BASELINE, HANDOFF-ARCHIVE, AMEM-OUTAGE, CI-CD, HOST-NATIVE-CUTOVER, OLLAMA-CLOUD-COST-AND-LIMITS, RETIRED-two-process-topology, host-native-migration-caveats, single-process-deploy-caveats, spec31-graph-walk |

### 9.2 Code

| area | read |
|---|---|
| live hook | `~/.hermes/hooks/agent-memory-pre.sh:1-544` (full); diff against `deploy/hermes/agent-memory-pre.sh` |
| Hermes integration | `agent/turn_context.py:117-138, 967-1030, 1150-1175`; `hermes_cli/hooks.py:116`; `shared_metrics_efficiency.py:97-113`; `config.yaml:106-150, 217-221` |
| search | `server/src/routes/search.rs` (full); `core/src/memory_parts/part04.rs:1-190`; `search_parts/part01.rs:1-246` |
| usage side effects | `memory_parts/part03.rs:135-190, 259-301` |
| graph lane | `server/src/routes/graph_lane.rs` (full); `core/src/graph_retrieval_parts/part01.rs` outline |
| entity reader | `entity_reader_parts/part01.rs:140-260` |
| module headers | `entity_graph.rs`, `graph_lane.rs`, `graph_retrieval.rs`, `eval.rs`, `grade_gate.rs`, `condense.rs`, `fulltext.rs`, `vector/mod.rs`, `code_index.rs`, `codeidx/src/lib.rs`, `routes/graph_context.rs`, `routes/health.rs` |
| telemetry classification | `entity_graph_nav_parts/part01.rs:6-41` |
| MCP | `mcp/src/tools_parts/part02.rs:79-98`, `part03.rs:1`, `part04.rs:1-75` |
| jobs | `server/src/job/no_loss_gate.rs:1-8`, `canary.rs:1-60` (grep) |
| deploy | `deploy/systemd/amem.service` (Environment lines) |
| routes | `server/src/routes/mod.rs:114-225` |
| not read | `vector/hnsw_backend*`, `condense_parts`, `consolidate_parts` beyond grep, `crates/server/src/job/{backup,consolidate*}` (out of scope) |

### 9.3 Literature query log (2026-12-17)

| endpoint | query | screened / kept |
|---|---|---|
| arXiv `id_list` (5 batches, Sonnet agent) | 46 anchor ids (§5) | 46 / 46 |
| OpenAlex `works?search=` | "The Probabilistic Relevance Framework: BM25 and Beyond"; "Reciprocal rank fusion outperforms condorcet…" | 8 / 2 |
| arXiv `id_list=2608.28978` | verify the id cited in the AMEM item | 1 / 1 |
| arXiv `search_query` | `all:"memory agent benchmark" AND all:incremental` | 0 |
| arXiv `search_query` | `ti:"context rot" OR ti:"context engineering"` | 6 / 2 (2611.04169, 2606.29718) |
| arXiv `search_query` | `ti:"prompt caching"` | 6 / 1 (2610.34817) |
| arXiv `search_query` | `all:"retrieval feedback loop" AND all:memory` | 0 |
| arXiv `search_query` | `ti:"agent memory" AND ti:benchmark` | 6 / 3 (title-screened) |
| arXiv `search_query` | `ti:memory AND ti:agents AND abs:irrelevant AND abs:injected` | 2 / 2 (2610.27714 abstract read; 2607.28103 title) |
| arXiv `search_query` | `ti:"code graph" AND abs:agent AND abs:context` | 2 / 2 (2408.03910 already kept; 2611.17388 abstract read) |
| arXiv `search_query` | `abs:"LLM-as-a-judge" AND abs:"position bias" AND ti:systematic` | 3 / 3 (2406.07791 abstract read; 2604.23178, 2606.19544 title) |
| arXiv `search_query` | `ti:"when to retrieve" OR ti:"adaptive retrieval"` | 6 / 2 (title-screened) |

**Totals:** about 86 screened, **61 kept**. Endpoint failures: none (Semantic Scholar and Crossref not used). arXiv returns no venue, so venue fields are "arXiv" except the two DOI classics (FnTIR 2009, SIGIR 2009). The 46 anchor ids were chosen from prior knowledge and then verified; this is not a systematic review. A paper submission would need a proper PRISMA-style search, especially to confirm P1's and P5's novelty.

### 9.4 AMEM store research (read-only REST; side effects disclosed at the top)

- **Queries:** the 9 brief terms plus "g5 verdict entity graph judged", "graph consumption not certified" and "graph rag intervention", each × topics workspace, amem and global, k=8 (36 calls).
  - Telemetry occupied 1–8 of 8 results per call.
  - "extraction freshness NEED-003" and "consolidation DEF-038" returned **8/8 telemetry**, so no knowledge was found for them.
- **Keys read and used:**
  - `amem/findings/g5-verdict-fail-plus-0.44-vs-0.50-bar-do-not-wire-the-entity-graph-2026-09-27` (CLEAN 36/36, 8.25 → 8.69, W/L/T 8/2/26, one −6.0 loss, ~12 kB block);
  - `amem/findings/graph-rag-intervention-2026-09-29-to-10-03` (+0.375, lane-h1 +0.075, 92 % incremental, 0 spontaneous calls, C139);
  - `amem/findings/graph-consumption-not-certified-cause-is-measured-2026-09-28`;
  - `amem/findings/graph-lane-masked-protocol-was-98pct-seed-rule-2026-09-25`;
  - `amem/findings/concept-graph-remeasured-then-disabled-2026-09-25`;
  - `workspace/research/opus-rereview-amem-graph-2026-12-16`.
- **Keys read but not load-bearing:** `research/rag-architectures-at-a-glance-chart`, `agent-memory/readme/architecture-at-a-glance/chunk-0000`, `amem/review/whole-codebase-2026-09-27/manifest`, `hermes/rules/amem-context-trap-fixed-2026-09-19`.
- **Telemetry samples:** `workspace/activity/ledger/20261217/call_23ooklvm` and `workspace/activity/gate/20261217/<task>`.
- **Traffic replay:** 40 random distinct 30-day queries (seed 17) × search/lane/graph-context.
- **Gold replay:** 24 gold questions × search k=10 + lane.

## Verification of this report

Every (M) number can be re-taken read-only with:
- the `python3 -I` snippets over `~/.hermes/state/amem-access.log` / `amem-hook-firings.log`;
- `curl` against `/v1/memory/workspace/{search,graph-lane,graph-context}`, `/v1/graph/stats`, `/v1/code/<repo>/files` and MCP `tools/list`.

Re-takes should use the no-track header once it exists (change #1), so measurement stops perturbing ranking.
