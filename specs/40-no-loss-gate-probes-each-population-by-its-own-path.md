# amem — spec-40: the no-loss gate probes each population through the path that serves it

#: depends=spec-36,spec-37 status=done block=-

- **Project**: `/projects/amem`
- **Authored**: 2026-12-18 from the production-readiness review (B2, finding 1.8).

## Verified premises (2026-12-18)

- Spec-36 made `retrieve_semantic(None, …)` exclude telemetry by default (`retrieve_semantic_with(..,
  include_telemetry = false)`), and that is what hooks use.
- `probe_copy` (`crates/server/src/job/no_loss_gate.rs:354-438`) loads the WHOLE corpus (`load_corpus(dir)`,
  43,965 items, ~39.1k telemetry) and queries once per unique term-set via `mem.retrieve_semantic(None,
  &query, k)` — so every telemetry probe is Unreachable by construction: predicted global
  `unreachable_rate` ≈ 0.89–0.95, failing the gate nightly while the knowledge-only rate may be fine.
- The gate threshold (`0.17`) and populations (global + knowledge) are the registered definition and stay
  unchanged.

## Requirements

- **R1 — each population is probed through the path that serves it.** Knowledge items (not
  `is_telemetry_key`) are probed with the default path `retrieve_semantic(None, &query, k)` (the hook/MCP/REST
  default). Telemetry items (`workspace/activity/*`) are probed with
  `retrieve_semantic_with(None, &query, k, true)` (the `include_telemetry=true` escape hatch). A pure helper
  `include_telemetry_for_probe(key: &str) -> bool` returns `is_telemetry_key(key)` and is the only place
  this decision is made.
- **R2 — the reported numbers keep the same definitions.** Global `unreachable_rate = unreachable /
  total` over ALL probes (both populations, each on its own path); `knowledge_rate` over knowledge probes
  only, as today. Thresholds unchanged; the failure/pass lines keep naming the rate that failed.
- **R3 — no cross-population cache bleed.** The per-query result cache is keyed by `(query, include_telemetry)`
  so a query shared by a knowledge and a telemetry probe keeps both answers.
- **R4 — near-miss controls (tests).** On a small store copy built in the test:
  - a telemetry probe is reachable via the `include_telemetry=true` path and unreachable via the default
    path (proves the switch is real, not assumed);
  - a knowledge probe is reachable via the default path;
  - with the flag off (control), the same telemetry query on the default path yields the old
    unreachable classification;
  - `include_telemetry_for_probe` maps telemetry keys to true and a near-miss `workspace/activity`-like
    knowledge key (e.g. `workspace/activity` prefix check is exact on `workspace/activity/`) to false.
- **R5 — gate on a copy, never the live store.** `amem job no-loss-gate` continues to copy the store to
  scratch (now sparse-aware, spec-41) and probe the copy; the pass line prints `total`, `knowledge_total`,
  both rates, and `include_telemetry` counts.
- **R6 — verification on tonight's store copy.** After landing: run the gate against a copy of the 12-18
  store (not the live one) and record both rates in QUEUE-MASTER; both must be ≤ 0.17 for the gate to pass
  and the run is written down before the 05:45 timer runs the real one.

## Exit criteria

- [ ] `cargo test -p agent-memory-server --lib job::no_loss_gate 2>&1 | grep -q 'test result: ok.'` and the
      new control test `telemetry_probes_use_the_include_telemetry_path` passes
- [ ] `cargo test -p agent-memory-core --lib eval 2>&1 | grep -q 'test result: ok.'`
- [ ] `grep -q 'retrieve_semantic_with' crates/server/src/job/no_loss_gate.rs`
- [ ] on a copy of the 12-18 store: `no-loss gate PASSED` or a recorded `REGRESSION` line with both rates in QUEUE-MASTER
- [ ] `cargo xtask gate` rc 0

## Guardrails

- Threshold, populations and `max(k)` are unchanged — this fixes the probe path, not the bar.
- Never probe the live store; the copy + scratch path stays (spec-41 guard still applies).
- A probe that cannot retrieve its own item must stay Unreachable (no self-key matching shortcut).

## Files to Modify

- `crates/server/src/job/no_loss_gate.rs`, `crates/server/src/job/no_loss_gate_tests.rs`,
  `crates/core/src/eval_parts/part01.rs` (only if the report needs the per-population split),
  `docs/ops/QUEUE-MASTER.md`, `HANDOFF.md`.

## Live verification 2026-12-18T15:02Z (deploy `0.1.0+d3c9f2d`)

`amem job no-loss-gate` on the host (copy of the live store): `REGRESSION:
unreachable_rate=0.060907 knowledge_rate=0.590752 > threshold=0.17 (total=43230 hit=18974
sibling=21623 unreachable=2633 … knowledge_total=4044 knowledge_unreachable=2389)`, elapsed 300 s.
The probe-path fix works — with telemetry probed via `include_telemetry=true` the global rate fell
from the predicted 0.89–0.95 to 0.061 — and the knowledge-only rate is now the informative number:
59 % of knowledge probes cannot retrieve their own item by their own rare terms. That is a real
retrieval defect and/or a probe race (the gate's fresh AgentMemory rebuilds the HNSW index in the
background; probes may start before the vector lane is ready). Threshold unchanged; tracked as
DEF-066.
