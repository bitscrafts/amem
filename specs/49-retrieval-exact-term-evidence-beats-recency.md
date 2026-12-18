# amem — spec-49: exact query-term evidence beats the recency prior (DEF-066 part 3)

#: depends=spec-48 status=done block=-

- **Project**: `/projects/amem`
- **Authored**: 2026-12-18 after the live no-loss gate on `0.1.0+14e5f6e` (spec-48 in):
  `knowledge_rate=0.224868` (knowledge_total=1890, unreachable=425, threshold 0.17 unchanged).

## Verified premises (2026-12-18)

- Spec-48's wider window did not move the rate (0.216 -> 0.225): the candidates were already
  fetched. Cross-topic REST probes (`/v1/memory/_all/search`, the hook path) on the live service
  put the "unreachable" items at global ranks 16 and 18 (topic-scoped 4-10; `rest-api-queries
  stateless` -> `agent-memory/runbook/rest-api-queries` rank 16 at k=30/100).
- Ranking = RRF score x temporal decay. Ordinary knowledge carries a decay floor of 0.1; a
  60-120-day old item scores ~0.3-0.5 of a fresh one. Gate queries are built from the item's own
  identity terms (key segments + tags, `candidate_terms`), so a target matches BOTH terms while
  fresh competitors match one — yet the recency factor lets fresh partial matches outrank it.

## Requirements

- **R1 — identity evidence.** `search::query_term_evidence(query, item)` returns the fraction of
  distinct whitespace-separated query terms (quotes stripped, lowercased) found in the item's KEY
  and TAGS only (`0.0` for an empty query). Content-only matches are NOT evidence: the identity
  restriction is what keeps spec-06's used-outranks-unused invariant (a full-content query gives
  both fixtures evidence 0, so the real decay order stands). In `retrieve_semantic_with` the
  effective decay is `decay.max(ev)`: identity evidence pins the fused score against the recency
  prior, while content-only queries (evidence 0) keep the real decay untouched. No change to RRF,
  half-lives, floors, lanes, k, window or threshold.
- **R2 — tests.** Unit (`search::tests::part1`): both identity terms -> 1.0, one of two -> 0.5,
  none -> 0.0, content-only match -> 0.0, blank -> 0.0. Integration
  `integration_retrieval_old_exact_evidence`: 30 fresh items whose tag carries one query term,
  1 old (400 d) item whose key+tags carry both terms, 1 old control matching one term;
  `retrieve_semantic(None, "finding-cobalt-calibration turbine", 3)` must contain the identity
  match. Test fails with the evidence term removed (verified by temporary revert:
  `effective_decay = decay` -> FAILED), and the existing spec-06 usage-retention test (used >5x
  unused on a full-content query, 7 passed) keeps passing because its query has evidence 0.
- **R3 — live verification.** Deploy, run `amem job no-loss-gate` on the host: threshold 0.17
  unchanged; if `knowledge_rate <= 0.17` the row closes with the measured number; if not, the
  number and next hypothesis go to QUEUE-MASTER (no threshold edit).
- **R4 — hook latency** measured after deploy stays within the canary budget.

## Exit criteria

- [ ] `cargo test -p agent-memory-core --lib search::tests 2>&1 | grep -q 'test result: ok.'`
- [ ] `cargo test -p agent-memory-core --test integration_retrieval_old_exact_evidence 2>&1 | grep -q 'test result: ok. 1 passed'`
- [ ] live `amem job no-loss-gate` after deploy: recorded `knowledge_rate`
- [ ] `cargo xtask gate` rc 0

## Guardrails

- Threshold, k and terms unchanged; the probe population (spec-46) and window (spec-48) unchanged.
- Only exact-term evidence raises the decay factor; an old item with a weak lexical match decays
  exactly as before (the integration test keeps such an item in the corpus as a control).
- The function is a pure ranking input — no store, no IO, deterministic.

## Files to Modify

- `crates/core/src/search_parts/part01.rs`, `crates/core/src/memory_parts/part04.rs`,
  `crates/core/src/search/tests/part1.rs`,
  `crates/core/tests/integration_retrieval_old_exact_evidence.rs`,
  `docs/ops/QUEUE-MASTER.md`, `HANDOFF.md`.

## Live verification 2026-12-18T18:00Z (deploy `0.1.0+f562986`)

- `amem job no-loss-gate`: **`ok rate=0.004420 knowledge_rate=0.046561 threshold=0.17
  total=41399 unreachable=183 knowledge_total=1890 knowledge_unreachable=88`**, exit 0 (~232 s).
  Before (same day, spec-48): `knowledge_rate=0.224868`; after spec-46: 0.216402; before: 0.590752.
  Threshold (0.17), k (10), terms (2) and the populations (telemetry excluded + review inbox
  excluded) are unchanged. DEF-066 is closed by the two fixes (spec-46 inbox population, spec-49
  identity-evidence decay) — not by a check edit.
- Search latency measured on the live service after the wider window: 40-55 ms per `/v1/memory/
  _all/search` (k=10), well inside the hook budget.
