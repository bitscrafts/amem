# Operator decisions — 2026-12-16 (the 6 open questions of the closing round)

> **Status: reference (dated record).** Kept for provenance; it describes the state at its own date, not the current system — see `docs/INDEX.md` for the catalogue and `HANDOFF.md` for current state.

The operator was given six open questions with options; the decisions below are his (message of
2026-12-16, same day): Q2 option 1, Q1 option 1 with option 2 **recorded for a future test**, Q3 option 1,
Q4–Q6 "follow the suggestions". Everything here is English (HARD RULE 0j); quotations are verbatim.

## Q1 — DEF-004: ledger rows are TELEMETRY, not knowledge (DECIDED: option 1)

- **Decision**: rows under `workspace/activity/` (the per-tool-call ledger the Hermes hook writes) are
  **telemetry**. They are excluded from the coverage metric and from any future entity extraction.
  Coverage counts KNOWLEDGE items only.
- **Implemented**: `entity_graph_nav::TELEMETRY_KEY_PREFIX` / `is_telemetry_key` /
  `coverage_split`; `GET /v1/graph/stats` (`AgentMemory::graph_stats`) returns `entities`, `relations`,
  `entities_with_items`, `items_covered`, `live_items`, `knowledge_items`, `telemetry_items`,
  `knowledge_coverage`. Tests: `telemetry_keys_are_split_from_knowledge_in_the_coverage`,
  `graph_stats_reports_the_coverage_split`.
- **Option 2 — RECORDED FOR A FUTURE TEST, not adopted**: treat ledger rows as knowledge (embed them,
  extract entities from them, denominator = every live item). Cost: the ledger is ~95 % of the store
  (~42 k items) — full extraction over it is expensive and noisy. Do it as an A/B test on a store copy
  before ever flipping the metric.

## Q2 — NEED-003 / DEF-005: build the minimal maintenance runner (DECIDED: option 1)

- **Decision**: do the minimal runner now (NEED-003 minimal): lease + idle gate + incremental
  extraction of pending KNOWLEDGE items (Q1 option 1) + `incremental == rebuild` parity test (DEF-005).
- **State**: in progress — see QUEUE-MASTER. The code graph parity side already exists in spirit
  (`code_index` re-derives the whole repo per apply); the entity-graph side has NO incremental merge
  today: `entity_graph load` replaces the whole graph from a dump. The runner therefore starts with the
  merge + parity test.

## Q3 — NEED-014 2b concept-graph quality (DECIDED: option 1)

- **Decision**: build a NEW gold set (~30–40 questions from the real corpus with gold keys) and re-run
  the pre-registered lexical-lane gates (`graph_lane_harm_gate` G2, and the paired gates) on a store
  copy. If it passes, wire the expansion into search; if it fails, the concept graph stays reachable
  only through `GET /v1/memory/:topic/related` (it is on again, default true, background rebuild).
- **State — DONE, the gate FAILED**:
  - Gold set: `docs/ops/GRAPH-LANE-GOLD-2026-12-16.jsonl` (24 real corpus questions, gold keys verified
    present in the copy).
  - Probe: `examples/concept_graph_eval.rs` (the concept-graph reader `retrieve_related` vs plain
    `retrieve_semantic` on the same gold set, k=10; raw rows in `docs/ops/CONCEPT-GRAPH-EVAL-2026-12-16.txt`).
  - Result on the 05:30Z store copy (43 534 items, concepts 584 k nodes / 6,3 M edges): base hits
    **15/24**, related hits **7/24**, **gained 0, lost 8**, mean top-10 overlap 0.358,
    gained/lost = 0.00 against the G2 bar of >= 2.
  - **Decision outcome**: the expansion HURTS retrieval; the concept graph is **NOT wired into search**.
    It stays on (default true, background rebuild, `GET /v1/memory/:topic/related`).

## Q4 — NEED-013 HNSW nondeterminism (DECIDED: option 1 — known limitation)

- **Decision**: document as a known limitation; do NOT invest in a deterministic rebuild.
- **Evidence** (measured 2026-12-16, `examples/hnsw_overlap_probe.rs`, 39 793 vectors, 20 queries, k=10):
  two full rebuilds of the same vectors share **0.965** of their top-10 on average (min 0.90);
  recall@10 against exact brute force is **0.89**. Gate #18/#19 measured 3/5 under load on a small
  corpus.
- **Why it is acceptable**: the HNSW cache (NEED-004) means a normal restart restores the dumped graph
  (0.6–1 s, `(from cache)`) and reproduces the same ranking; a from-scratch rebuild only happens when
  vectors changed or the cache is invalid.
- **What stays off**: the set-equality assertion in `integration_persistence` stays off (it would be a
  check the system does not meet).
- **Consequence for a test (2026-12-16)**: `integration_concept_graph_flag::retrieval_is_identical_with_and_without_the_graph`
  compared RRF scores across two independent HNSW builds and failed with a ~0.8 % difference (ranks
  swapped inside the vector lane — DEF-019, not the graph flag). The vector lane is now pinned out in
  that test (`calibration_sample_size` above the corpus: vectors pending → BM25 only and deterministic),
  which is also the lane where the graph historically leaked (expansion terms in the BM25 query). The
  score check itself stays exact (1e-6 relative); the test passes 3/3 consecutively.

## Q5 — the `live_items` drop (DECIDED: options 2 and 3)

- **What happened**: live_items 43 876 at 04:43Z → 42 211 at 11:39Z with no journal line.
- **Diff against the daily backup (option 3)**: the 05:30Z backup generation
  `amem-20261216T053000Z` (copy in `_tmp/amem-backup16`) has **43 534** live items, so the drop happened
  AFTER 05:30Z (43 876 → 43 534 in the 04:43–05:30 window is our own writes; 43 534 → 42 211 after it is
  the drop).
- **Audit logging (option 2)**: `POST /v1/memory/consolidate` — the only API path that can archive/evict
  — now logs `consolidate: request received (audit)` with the caller's user-agent and options, and
  `consolidate: done (audit)` with `archived`, `merged`, `semantic_merged`, `llm_calls`.
- **Open**: whether the 05:30–11:39 consolidation was an operator action or another session — the audit
  line will name the next one.

## Q6 — disk ceiling policy (DECIDED: option 1)

- **Decision**: warn at **85 %** (the warning at 90 % came too late on 2026-12-16, when the podman LV hit
  100 % and 122.9 GB had to be freed by hand).
- **Implemented**: `disk-guard.sh` (skill `disk-janitor`) default `DISK_WARN_PCT=85`; the Hermes cron
  `disk-guard` (every 5 minutes, `--apply --quiet`) is unchanged otherwise: it still acts at 95 % with a
  manifest.
