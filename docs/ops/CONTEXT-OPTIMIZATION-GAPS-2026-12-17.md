# Context injection — optimisation gaps and plan (2026-12-17)

How amem contextualises an agent today and every measured gap between the current behaviour and a
fully optimised context pipeline. This is a planning document: each gap has its evidence, the
action that closes it and an acceptance criterion. Tracked in `docs/ops/QUEUE-MASTER.md`
(NEED-017…NEED-020, OPS-024) and feeds `PRODUCTION-READY-ROADMAP-2026-12-16.md` WP-3/WP-4.

## What happens today (measured 2026-12-17)

- `pre_llm_call` hook injects, before every model call and without a tool call: hybrid search
  results plus a graph block (concept lane + entity relations; 3 s timeout, bounded chars).
  Measured: 115 injections in 24 h, **mean 2 778 chars (~700 tokens) per call**, `graph=yes` in
  86 % of firings (`~/.hermes/state/amem-hook-firings.log`).
- Entity graph: 13 347 entities / 27 554 relations, **1 500 of 4 043 knowledge items covered
  (35.8 %)**; 39 591 telemetry items are excluded by design (DEF-004). Extraction freshness
  ≈ 2.7 % (NEED-003). Graph-lane quality judged **+0.44 on a 0–10 scale against a +0.50 bar**
  registered before the run (the injected header states this).
- Graph endpoints stay fast during consolidation (entity graph = in-memory `Arc` snapshot;
  concept graph = `RwLock` reads; graph-context answered in 6.9 ms). Store-backed paths
  (search, writes, health stats) contend with consolidation write transactions; the pre-LLM
  hook skips the graph block when its search step fails, and prints "UNREACHABLE — HALT" when
  search gets no HTTP status.
- Injection is push-only and Hermes-specific. Other agents only *pull* through MCP/REST
  (`graph_context`, `graph_lane`, `search_memory`, …); no per-agent onboarding/config yet.
- There is **no measurement of net token savings** (A/B with injection off vs on). What exists
  is lane-quality judgement and character counts.

## Gaps

| id | gap | evidence | impact | action | acceptance |
|---|---|---|---|---|---|
| **OPT-1** | No token-savings measurement | no A/B run; only chars/injection measured | cannot claim or tune savings | fixed task set (10–20 representative tasks), two arms (`AGENT_MEMORY_GRAPH_IN_CONTEXT=0` vs `1`, and injection off vs on), count tool calls and prompt tokens per task; report paired deltas | report with per-task numbers and a bar registered before the run |
| **OPT-2** | Fixed per-turn token cost | 2 778 chars mean, every call, independent of relevance | pays ~700 tokens on trivial turns | adaptive budget: skip when top score below threshold; cap total chars per session (dedupe repeated blocks); measure hit-rate of injected vs used items | budget switch documented + measured mean chars/call down without lane-quality drop below the bar |
| **OPT-3** | Knowledge coverage 35.8 %, freshness 2.7 % | graph stats; NEED-003 drain errors (`truncated mid-JSON`) | graph lane empty for most topics — the 14 % `graph=no` firings and weak entities | finish the drain (robust truncated-JSON handling, per-item fail-and-continue, incremental cache), then re-measure coverage | coverage of knowledge items ≥ 80 % with zero silent drops; graph-lane judgement re-run |
| **OPT-4** | Graph lane below the bar | +0.44 vs +0.50 | lane adds noise/size for marginal value | improve entity linking, relation typing, ranking, block formatting; re-run the same judged harness | lane judgement ≥ +0.50 |
| **OPT-5** | Push only for Hermes | hook script outside product; other agents pull | other agents pay for discovery or miss context | generic agent integration doc (MCP/REST, config `amem.json`, examples); optional `amem hook …` subcommands and MCP `instructions`; keep Hermes hooks as scripts | a documented, tested path for at least one non-Hermes MCP client |
| **OPT-6** | 14 % firings without graph block | firings log | missing context on those turns | diagnose (search fail vs empty graph vs timeout) and make the hook call graph-context independently of search success | log distinguishes the cause; graph=yes ≥ 95 % on a day with service up |
| **OPT-7** | Consolidation starves the store | DEF-038: health/write probes blocked during nightly pass | hooks degrade/time out during the nightly window | `amem job consolidate` in the binary, observable consolidation state in `/v1/health`, keep a cheap health/stat path off the write lock, abort gracefully on shutdown | during a full nightly pass health answers < 1 s and hooks inject normally; test covers it |
| **OPT-8** | Concept-graph footprint | ≈1.1 GB RSS, 6.3 M edges, 103 s boot rebuild (NEED-014) | memory/ops budget on the host | budget the graph (pruning policy, lazy load, cap), measure after | steady RSS budget set and met; boot rebuild under target |
| **OPT-9** | Multi-agent configuration | env-only config; no `amem.json` | each agent needs hand-written env; docs repeated | `amem.json` + `amem config show/check` (env vars stay supported) + per-agent integration guide | config doc + show/check tests; guide verified against a real client |
| **OPT-10** | Cross-session memory reuse not measured | task record write at session end, no read-back metric | unknown whether saved task records are reused | instrument: count searches hitting task records/insights; include in metrics | one metric series and a monthly summary |

**Progress 2026-12-17:** OPT-7 — `amem job consolidate` landed in the binary (replaces the
archived `amem-consolidate-cron.sh`, unit `amem-consolidate.service`); health fields for a running
consolidation still pending. OPT-1 baseline not started. OPT-9 done: `amem.json` config + `config show|check` + `CONFIG.md`; OPT-5 guide written (`AGENT-INTEGRATION.md`: MCP HTTP, REST, stdio bridge, prompt-hook pattern). OPT-3: `/v1/health` reports `graph_coverage` (knowledge/covered/ratio/telemetry); drain errors retry by construction; the real drain run (~2 543 items) pending an operator window.

## Phases

1. **P1 — trust the pipeline (now):** OPT-7 (`amem job consolidate`, DEF-038) and DEF-032e CAS;
   then OPT-1 baseline A/B (before changing injection behaviour, so the bar is set from a clean
   measurement).
2. **P2 — fill the graph:** OPT-3 drain and coverage, OPT-4 lane quality, OPT-6 missing blocks.
3. **P3 — make it cheap and general:** OPT-2 adaptive budget, OPT-9 `amem.json` + generic agent
   guide, OPT-5 non-Hermes path, OPT-10 reuse metrics.
4. **P4 — footprint:** OPT-8 concept-graph budget.

## Open decisions for the owner

- Whether telemetry (`workspace/activity/*`) stays outside the coverage denominator (DEF-004
  recorded answer: yes).
- Which non-Hermes agent is the reference client for OPT-5 (e.g. any MCP HTTP client / Claude
  Code / Codex / pi).
- Whether the graph block should be injected into *every* turn or only when the query looks
  knowledge-seeking (affects OPT-2).
