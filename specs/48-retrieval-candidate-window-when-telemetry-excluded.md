# amem — spec-48: the default retrieval must not starve knowledge behind telemetry candidates (DEF-066 part 2)

#: depends=spec-36,spec-40,spec-46 status=partial block=-

- **Project**: `/projects/amem`
- **Authored**: 2026-12-18 after the live no-loss gate on `0.1.0+028b23c` (`knowledge_rate=0.216402`,
  `knowledge_total=1890`, `unreachable=409`).

## Verified premises (2026-12-18)

- `retrieve_semantic_with` excludes telemetry at step 5 (after RRF fusion) while both lanes fetch
  only `over_fetch = max(k*10, 50)` candidates. Telemetry is ~90-95 % of the store (39 369 of
  43 416), so a k=10 probe sees a 100-candidate window with ~10 non-telemetry rows at best; the
  knowledge target is frequently outside it although its vector and fulltext doc exist.
- Live evidence: the gate's 409 unreachable knowledge items include `agent-memory/runbook/rest-
  api-queries`, `agent-memory/status/current`, `2026-11-22/resume-point`; every one has a vector
  (checked on a copy) and the topic-scoped REST search ranks it 4th-10th, while the global
  (`_all`, the hook path the gate probes) search misses it even at k=30.
- `store_insight`-seeded copies show the same effect with 150 identical telemetry rows.

## Requirements

- **R1 — candidate window compensates for the telemetry share.** When `include_telemetry` is false,
  `over_fetch = max(k * 50, 500)` (was `max(k*10, 50)`); with the flag on it stays `max(k*3, 20)`.
  Justification: exclusion happens after fusion, so the window must hold >= k non-telemetry rows
  even at 98 % telemetry. The window is a constant, not a config knob; the final result count is
  still `k`.
- **R2 — test (falsifiable before the fix).** `integration_retrieval_telemetry_exclusion`:
  150 fresh telemetry rows whose text equals the query, plus one older knowledge item with a
  near-identical text; `retrieve_semantic(None, query, 1)` must return the knowledge item (with
  the old window the test fails: the 50 candidates are all telemetry).
- **R3 — live verification.** Deploy, then run `amem job no-loss-gate` on the host: `knowledge_rate`
  must fall to <= 0.17 with threshold, k, terms and populations unchanged; result recorded in
  QUEUE-MASTER/HANDOFF (if it stays above, the measurement goes in the queue and the next
  hypothesis is recorded — no threshold change).

## Exit criteria

- [ ] `cargo test -p agent-memory-core --test integration_retrieval_telemetry_exclusion 2>&1 | grep -q 'test result: ok. 4 passed'`
- [ ] `grep -q '(k \* 50).max(500)' crates/core/src/memory_parts/part04.rs`
- [ ] live `amem job no-loss-gate` after deploy: `ok` with `knowledge_rate <= 0.17` (recorded)
- [ ] `cargo xtask gate` rc 0

## Guardrails

- Threshold 0.17, k=10, terms=2 and the populations of spec-40/46 are unchanged.
- The switch (`include_telemetry=true`) keeps its own window; no test expectation is weakened.
- Hook latency stays acceptable (measure the hook after deploy; 500-candidate window was ~ms).

## Files to Modify

- `crates/core/src/memory_parts/part04.rs`,
  `crates/core/tests/integration_retrieval_telemetry_exclusion.rs`,
  `docs/ops/QUEUE-MASTER.md`, `HANDOFF.md`.

## Live outcome 2026-12-18T17:35Z (deploy `0.1.0+14e5f6e`) — no effect; superseded by spec-49

- `amem job no-loss-gate`: `REGRESSION rate=0.014193 knowledge_rate=0.224868 threshold=0.17
  total=41358 unreachable=587 knowledge_total=1890 knowledge_unreachable=425` (was 0.216402).
  The wider window was not the limiting factor: live `/v1/memory/_all/search` puts the sample
  unreachable items at global ranks 16/18 (topic-scoped 4-10), i.e. the candidates ARE fetched but
  the recency decay demotes them below fresh partial matches. Recorded as DEF-066 part 3 (spec-49).
- The window change is kept: it is required whenever exclusion filters a telemetry-heavy index
  (the falsifiable test proves the starvation case with 150 telemetry rows) and it does no harm.
