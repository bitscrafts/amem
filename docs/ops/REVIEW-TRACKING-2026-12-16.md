# Review tracking — every finding and proposal from the two Opus plans (2026-12-16)

> **Status: review (dated record).** Kept for provenance; it describes the state at its own date, not the current system — see `docs/INDEX.md` for the catalogue and `HANDOFF.md` for current state.

Sources (the plans themselves live in the operator's `_tmp`, not in the repo):

- **S1** [`OPUS-REVIEW-fullreview-plan-2026-12-16.md`](OPUS-REVIEW-fullreview-plan-2026-12-16.md) (operator `_tmp`: `opus-fullreview-plan-20261216T132524Z.md`) — whole-codebase review at `22a1caf`:
  findings F01–F25, optimizations O1–O10, measurements M1–M10, dead code (Q3), gate blindness
  (Q4 = F25.x), design proposals §2.6, risks §2.8.
- **S2** [`OPUS-REVIEW-improvements-plan-2026-12-16.md`](OPUS-REVIEW-improvements-plan-2026-12-16.md) (operator `_tmp`: `opus-improvements-plan-20261216T1800Z.md`) — improvements at `22a1caf`: I-01–I-17,
  experiments R0–R5, retire list §4.3, ordering §4.4.

State legend: **closed** (implemented, gate/test-verified, evidence in the register), **partial**
(some sub-items done, rest open), **open** (not done, recorded), **unverified** (not found in
`QUEUE-MASTER.md` — needs a decision: do, defer, or drop), **proposed** (improvement not started).
The register (`QUEUE-MASTER.md`) remains the only authority for open work; this file is the
mapping from the plans to it, kept current when a row closes.

## S1 — Full review findings

| id | finding (short) | state | evidence / register row |
|---|---|---|---|
| F01 | live service unauthenticated on 0.0.0.0 | closed | DEF-027 single bearer layer over REST + `/mcp`; live no-token = 401 |
| F02 | code graph blind to uppercase paths | closed | case-sensitive identity (F11 re-review closed; `two_symbols_differing_only_by_case_are_two_entities`) |
| F03 | consolidation destroys knowledge | partial | F03a/c `ARCHIVE_VERSIONS`, F03b/d failed-archive counted, F03f decay cap 2 % (DEF-032); **F03e CAS open** (WP-1) |
| F04 | unbounded `k` can take the service down | closed | clamps + `tests/input_bounds.rs` (O3 applied) |
| F05 | runtime rebuilds lose concurrent writes | closed | F05a recalibration journal, F05b raw-vector rebuild, F05c concept-graph journal+replay (`integration_derived_index_integrity`) |
| F06 | BM25 loses docs / no graceful shutdown | closed | F06a SIGTERM drain+flush, F06b doc_count/repopulate (`integration_derived_index_integrity`; live shutdown lines) |
| F07 | code-index correctness on parse failure | closed | `integration_code_index_parse_resilience` (unparseable keeps previous facts; changed file rewrites lines) |
| F08 | billing/quota blindness in LLM client | closed | F08a reads error body, aborts on 402/403/quota-429 (`integration_llm_client_refusal`) |
| F09 | CLI footguns on the live store | closed | F09a env dropped from maintenance subcommands; same-store refusal |
| F10 | entity reader drops relations on uppercase | closed | re-review verdict 3a CLOSED |
| F11 | usage flush holds lock across I/O | closed | O2 `mem::take` short lock + merge-back; M4 timers doc |
| F12 | telemetry pays full cost of knowledge | partial | O1 telemetry out of concept graph + `AGENT_MEMORY_TELEMETRY` switch (closed); O7/O8 (skip embed/HNSW, candidate pool filter) **open, gated on M5** |
| F13 | lock poisoning can wedge the service | unverified | not in register — triage required |
| F14 | HNSW edge cases (journal on empty rebuild / phase) | partial | empty-rebuild closes journal and clears phase (F05 work); sub-item (b) not individually verified |
| F15 | `upsert_insight` read→embed→write race | unverified | not in register — triage required (related to F03e) |
| F16 | secrets in Debug/audit log (api_key) | partial | DEF-027 row covers F01/F16 (auth by construction); verify `LlmConfig` Debug redaction |
| F17 | health always ok / unauthenticated exposure | partial | health stays unauthenticated by design; honest health / status **I-07 open** |
| F18 | prompt templates `.replace()` collision | unverified | not in register — triage required |
| F19 | graph-read performance | closed | NEED-012 snapshot + adjacency (live 6–10 ms / 11–18 ms) |
| F20 | no-op code facts POST scans everything | closed | O5 tree digest + O6 only changed states |
| F21 | consolidation O(n²) + telemetry in candidates | partial | telemetry filter (O1) closed; O10 (precompute/band/LSH) **open** |
| F22 | concept-graph `remove_item` not inverse of `index_item` | unverified | not in register — triage required |
| F23 | MCP/REST drift | partial | NEED-015 closed (19 tools mirror REST); scope mapping / tag visibility / graph-lane flags not individually verified |
| F24 | dead or stale code | closed | dead-code task clean; 3 dead `pub fn` removed; serde attr strings counted as references |
| F25 | gate blindness | closed | falsify (6 gates), anti-vacuity landmarks + `--no-fail-fast`, `features` default, lint-files/deps-check/doc-drift in gate; F25.1–.11 applied |

## S1 — Optimizations, measurements, other sections

| id | item | state | evidence |
|---|---|---|---|
| O1 | telemetry out of the concept graph | closed | `telemetry.rs` + switch + `integration_write_path_telemetry` |
| O2 | usage flush outside the lock | closed | `usage_flush_tests`, O2 row |
| O3 | clamp k / max_visited | closed | (F04) `tests/input_bounds.rs` |
| O4 | graph-lane `by_key` in snapshot, hydrate top 3·k | unverified | NEED-012 covers snapshot latency; pre-rank optimisation not recorded |
| O5 | code no-op short-circuit (tree digest) | closed | commit `5f782ff` (O5) |
| O6 | only changed `CodeFileState` rows | closed | commit `5f782ff` (O6) |
| O7 | skip embed/HNSW for telemetry | open | gated on M5 (ranking change); register row `O7/O8 (pending gate)` |
| O8 | filter topic before candidate cut | open | same row as O7 |
| O9 | `retrieve_for_topic`/`by_tag` prefetch top-limit keys | unverified | not in register |
| O10 | consolidation precompute concepts / skip telemetry / band or LSH | open | tied to F21; register row `O10` |
| M1 | is auth off in production? | closed | measured: `AMEM_AUTH` present, no-token = 401 |
| M2 | who removed 1 323 items? | closed → **DEF-038** | nightly consolidation failure discovered from this trail (HTTP 000000 since 2026-12-03); WP-2 |
| M3 | large `k` kill test | unverified | clamps in code (F04); measurement not recorded |
| M4 | what is in the write path? | closed | `WRITE-STAGE-TIMERS-2026-12-16.md` + `write_stage_timers` example |
| M5 | telemetry out of candidate pool helps? | open | gate for O7/O8; needs gold set ≥40 (R0) |
| M6 | concept graph without telemetry | partial | `CONCEPT-GRAPH-EVAL-2026-12-16.txt`; O1 done |
| M7 | F02 on real data | closed | F9-next reconciliation rows (callers recall 1.000) |
| M8 | BM25 attrition | closed | F06b doc_count/repopulate tests |
| M9 | consolidation loss on live | unverified | needs a live check (blocked by DEF-038: no nightly runs) |
| M10 | (measurement plan tail) | unverified | not in register |
| Q3 | dead/stale code | closed | dead-code task clean (F24) |
| Q4 | test/gate blindness | closed | (F25) |
| §2.6 | design-level proposals | proposed | see S2 (improvements) |
| §2.8 | risks / ordering traps | open | tracked as the WP order in the roadmap |

## S2 — Improvements plan

| id | improvement (short) | state | note |
|---|---|---|---|
| I-01 | telemetry tier (redb+BM25 only) instead of on/off | proposed | combines O7/O8; needs M5/R0 |
| I-02 | in-service, budgeted entity extraction | proposed | overlaps NEED-003 drain (WP-3) |
| I-03 | single `context` call with character budget | proposed | — |
| I-04 | code ↔ knowledge readers (`mentions`) | proposed | overlaps NEED-010 |
| I-05 | blast radius endpoint | proposed | — |
| I-06 | telemetry retention and roll-up | proposed | — |
| I-07 | honest health + `/v1/status` | proposed | also F17 |
| I-08 | consolidation dry run and preview | proposed | useful after WP-2 |
| I-09 | "what changed since T" | proposed | — |
| I-10 | batch write | proposed | latency win for hooks |
| I-11 | effective-config dump (`amem config show`) | proposed | low effort, high diagnostic value |
| I-12 | `amem doctor` offline check | proposed | overlaps OPS-020 graph check |
| I-13 | rollback in one command | partial | deploy script keeps `.bak`; explicit `--rollback` not verified |
| I-14 | disk-aware writes | partial | ENOSPC incident 2026-12-16; keep-old-cache on ENOSPC present; free-% gating not done |
| I-15 | shared validation/DTO module for REST and MCP | proposed | — |
| I-16 | structured errors | proposed | — |
| I-17 | explicit usefulness feedback | proposed | — |
| R0 | gold set 24 → ≥40 questions | open | prerequisite for M5 / ranking experiments |
| R1 | telemetry out of candidate pools | open | = O7/O8 |
| R2–R5 | pre-registered experiments | proposed | in the improvements plan §4.2 |
| §4.3 | retire/simplify list | proposed | review when the backlog is worked |
| §4.4 | ordering (next two weeks) | proposed | superseded by the roadmap order for production-ready work |

## How this file stays true

- A row moves to **closed** only when the register row it cites is closed with evidence.
- **Unverified** rows are triaged first: each becomes a register row (DEF/OPS/NEED) or is dropped
  with a one-line reason in the register.
- New review artefacts (a re-review, a session) get their own tracking section here rather than a
  second file.
