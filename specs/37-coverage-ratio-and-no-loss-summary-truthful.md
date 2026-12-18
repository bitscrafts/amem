# amem — spec-37: 37-coverage-ratio-and-no-loss-summary-truthful
#: depends=- status=ready block=-

- **Project**: `/projects/amem`
- **Title**: coverage ratio cannot exceed 1; the no-loss gate reports the rate it failed on (DEF-051)
- **Authored**: 2026-12-18, from the first unattended-night verification (cron db84b8ecc1f4) and the
  Opus context-quality review (`docs/ops/OPUS-REVIEW-context-quality-paper-2026-12-17.md`).

## Verified premises (2026-12-18)

- `/v1/health` `graph_coverage`: `covered_knowledge_items=5474`, `knowledge_items=4033`,
  `ratio=1.3573` (impossible; the correct reading before the night was 1 446/4 047 = 0.3573). Source:
  `crates/core/src/entity_graph_nav_parts/part01.rs:36-44` `coverage_split`: the numerator counts every
  key in the `covered` set that is not telemetry, including keys that are no longer LIVE (archived/ghost
  references still carried by entity records).
- `no-loss-gate` summary line (`crates/server/src/job/no_loss_gate.rs` `run()`): on REGRESSION it writes
  `REGRESSION rate=0.068298 threshold=0.17 total=43940 unreachable=3001` and the final stdout line says
  `no-loss gate FAILED: unreachable_rate=… exceeds threshold` while the actual failing number is
  `knowledge_rate=0.712339`; `knowledge_rate` never reaches the summary file.

## Requirements

- **R1** `coverage_split(all_keys, covered)` counts `covered_knowledge` as
  `covered ∩ knowledge-keys(all_keys)` — unique live keys only. Invariant: `knowledge + telemetry ==
  all_keys.len()`, `covered_knowledge <= knowledge`, `ratio = covered_knowledge / knowledge <= 1.0`.
- **R2** `no_loss_gate.rs` renders both rates everywhere: summary line becomes
  `REGRESSION rate=<r> knowledge_rate=<k> threshold=<t> total=<n> unreachable=<u> knowledge_total=<kt>
  knowledge_unreachable=<ku>` (and the `ok ...` line mirrors it); the final stdout/stderr message names the
  rate that actually crossed the threshold (knowledge first when it is the one over). The exit codes stay
  0/1/2/3.
- **R3** No change to thresholds, populations, or probe logic.

## TDD Contract

| test (must fail before) | input | expected |
|---|---|---|
| `coverage_split_counts_only_live_knowledge_keys` (`crates/core/src/entity_graph_nav_parts/part01.rs` tests or `crates/core/tests/integration_graph_coverage.rs`) | all_keys: 2 knowledge + 3 telemetry; covered: those 2 knowledge, 1 ghost (`amem/ghost`), 1 telemetry | `(knowledge, telemetry, covered_knowledge) == (2, 3, 2)`; ratio <= 1.0; control with ghost excluded unchanged |
| `summary_line_reports_knowledge_rate` (`crates/server/src/job/no_loss_gate_tests.rs`, pure `outcome_summary` fn) | regression on knowledge (rate 0.06, k_rate 0.7, threshold 0.17) | line contains `knowledge_rate=0.7` and `REGRESSION`; ok line contains both rates |
| `failed_message_names_the_rate_that_failed` (pure `failure_headline`) | knowledge over, global ok | text contains `knowledge_rate` and does not claim `unreachable_rate` is the failing one |

## Exit criteria

- [ ] `cargo test -p agent-memory-core --features entity-graph --test integration_graph_coverage 2>&1 | grep -q 'test result: ok. 1 passed'`
- [ ] `cargo test -p agent-memory-server --lib no_loss_gate::tests::summary_line_reports_knowledge_rate 2>&1 | grep -q 'test result: ok. 1 passed'`
- [ ] `cargo test -p agent-memory-server --lib no_loss_gate::tests::failed_message_names_the_rate_that_failed 2>&1 | grep -q 'test result: ok. 1 passed'`
- [ ] `cargo xtask gate` rc 0

## Guardrails

- Do NOT clamp the ratio to 1.0 as a fix; the numerator must be computed correctly (a clamp hides ghosts).
- Do NOT remove the per-kind counters or the existing summary fields.
- Files <=450 lines.

## Files to Modify

- `crates/core/src/entity_graph_nav_parts/part01.rs` (`coverage_split` + unit test if space)
- `crates/server/src/job/no_loss_gate.rs` (`outcome_summary` / `failure_headline` pure helpers used by `run`)
- `crates/server/src/job/no_loss_gate_tests.rs`
