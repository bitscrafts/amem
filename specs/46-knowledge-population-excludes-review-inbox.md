# amem — spec-46: the no-loss knowledge population excludes the review inbox (DEF-066 fix)

#: depends=spec-40 status=ready block=-

- **Project**: `/projects/amem`
- **Authored**: 2026-12-18 from the DEF-066 diagnosis after spec-40's live gate run.

## Verified premises (2026-12-18, diagnosis on a copy `/var/tmp/diag-20261218`)

- Live gate after spec-40: `unreachable_rate=0.060907 knowledge_rate=0.590752`
  (`knowledge_total=4044 knowledge_unreachable=2389`).
- The store inspection (`diag_knowledge_vectors` on a copy) split the live rows:
  telemetry 39,373 (vector 38,644 / no vector 729), `amem-hold/*` review inbox **2,157** (ALL without
  a vector), non-inbox knowledge **1,890** (1,842 with vector / 48 without).
- `amem-hold/*` rows are the withheld-conflict inbox: written with `store_item` only, they carry
  NO embedding, NO fulltext document and NO graph node (spec-02 R5) and consolidation excludes
  them at its corpus choke point ("NOT live knowledge"). Yet `is_knowledge` in the no-loss gate only
  excluded telemetry, so 2,157 unretrievable inbox rows were counted as knowledge probes —
  2,157 of the 2,389 unreachable knowledge probes.
- The same bug understated `graph_coverage`: knowledge_items 4,047 included the 2,157 inbox rows
  (1,120 covered -> ratio 0.2767) instead of 1,120/1,890 = 0.59.

## Requirements

- **R1 — one definition.** `telemetry::is_hold_key(key)` (`amem-hold/` prefix) and
  `telemetry::is_knowledge_key(key)` = not telemetry and not hold. A unit test in the core pins
  `HOLD_KEY_PREFIX == format!("{HOLD_TOPIC}/")` so the inbox prefix and the consolidation constant
  cannot drift.
- **R2 — no-loss gate population.** `is_knowledge` delegates to `is_knowledge_key`;
  `is_probe_population_key(key) = !is_hold_key(key)` filters `probe_copy`'s item list so inbox rows
  are not probed at all (neither global nor knowledge): they are unretrievable by design and
  measure nothing. Telemetry stays probed through `include_telemetry=true`; knowledge on the default
  path. Threshold 0.17 unchanged, probe k/terms unchanged.
- **R3 — coverage denominator.** `coverage_split` counts knowledge and covered knowledge with
  `is_knowledge_key` (inbox excluded from numerator and denominator); `/v1/health` `graph_coverage`
  and `/v1/graph/stats` follow (knowledge_items 4047 -> 1890 on the live store, ratio ~0.59).
- **R4 — controls (tests).** `job::no_loss_gate`: `amem-hold/...` is neither knowledge nor probed;
  near-misses `amem-hold-lookalike/abc`, `amem-hold` (no slash) ARE knowledge and probed;
  telemetry stays probed but not knowledge. Core nav: coverage split ignores an inbox row even
  when it is referenced by an entity (covered), counts the lookalike, telemetry unchanged.
- **R5 — live verification on the same 12-18 store copy.** After deploy, `amem job no-loss-gate`
  must report `ok` with both rates <= 0.17 and the summary line showing the smaller population
  (knowledge_total ~1 890, total ~41 200); the result is recorded in QUEUE-MASTER and HANDOFF.

## Exit criteria

- [ ] `cargo test -p agent-memory-server --lib job::no_loss_gate 2>&1 | grep -q 'test result: ok. 13 passed'`
- [ ] `cargo test -p agent-memory-core --features entity-graph --lib review_inbox_keys_are_not_knowledge 2>&1 | grep -q 'test result: ok. 1 passed'`
- [ ] `grep -q 'is_knowledge_key' crates/core/src/telemetry.rs && grep -q 'is_probe_population_key' crates/server/src/job/no_loss_gate.rs`
- [ ] live `amem job no-loss-gate` after deploy: `ok` line with `knowledge_rate <= 0.17` (recorded)
- [ ] `cargo xtask gate` rc 0

## Guardrails

- Never raise the threshold or drop probes to pass: the population change follows the code's own
  definition of live knowledge (spec-02 R5); telemetry and knowledge probes are unchanged.
- A near-miss key that merely looks like the inbox stays in the population (control test).
- The inbox rows stay stored and reachable through `catalog`/`retrieve_by_tag`; only metrics and
  gates stop counting them as retrievable knowledge.

## Files to Modify

- `crates/core/src/telemetry.rs`, `crates/core/src/entity_graph_nav_parts/{part01.rs,part02.rs}`,
  `crates/server/src/job/no_loss_gate_parts/probe_path.rs`, `crates/server/src/job/no_loss_gate.rs`,
  `crates/server/src/job/no_loss_gate_tests.rs`, `docs/ops/QUEUE-MASTER.md`, `HANDOFF.md`.
