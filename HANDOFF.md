# HANDOFF — amem

**Date**: 2026-09-23 (session close)
**Status**: GREEN — five items closed today; Part A of synthesis committed
**HEAD**: `e11d7f1` · production `0.1.0+227a5a7` (`git_dirty=false`) · ~1,195 live items

## One-glance state

| | |
|---|---|
| repo | clean at `e11d7f1`, 0 uncommitted |
| production | `0.1.0+227a5a7`, dirty=false, active, ONE process |
| gates | **310 tests / 0 fail** · clippy **29** (= baseline) · fmt **141** (< HEAD 166) |
| register | **69 rows** (C1–C69), 0 malformed |
| open | C54 (watch) · C67/C68 (reported, out of scope) · spec-07 Part B |
| cron | consolidation `0 5` UTC · backup `30 5` · no-loss gate `45 5` · health watch `0 7` |

## Closed today

**C55 — the residual was a QUERY PARSER bug, not ranking** (`227a5a7`, deployed).
`parse_query` is strict, so a term containing `:` aborted the **entire query**.
Live before: every colon query was HTTP 500. Fixed with `parse_query_lenient`;
41.79% → 16.68% unreachable, `query_errors` 297 → 0, and 0 of the 297 were absent
from the index or a rank loss.

**C66 — the no-loss promise is ENFORCED, not observed** (`59f8803`, in cron).
Real FastEmbed embedder (not a mock), four distinct exit codes so a crashing probe
cannot read as a pass, and a self-check that PROVES the gate can fail. First real
run: 0.1298 unreachable over 1179 items.

**C64 — the test-workspace leak** (`590cb03`). 4,558 dirs / 7.3 GB had accumulated
in a gitignored directory. Process-exit sweep chosen over a `Drop` guard, with
reasoning. Proven by measurement: 3 consecutive suites, 0 dirs left each time.

**C49 — cron pinned to UTC** (`CRON_TZ=UTC`, 05:00/05:30/05:45), out of the
deepseek free-tier peak window (01:00–04:00 UTC) and no longer drifting with BST.

**Suggestion (c) — a consolidation health watcher** (`deploy/consolidate-health.sh`,
cron `0 7` UTC). ~20 counters were computed nightly and nothing watched them. Six
self-check cases, and the self-check earned its keep immediately: it caught a real
defect in the first version (an unparsable summary fell through to "ok" instead of
exit 2).

**Suggestion (d) — 1.4 GB of dead weight removed**, after proving the graph is
derived: startup logs `concept graph rebuilt from live items (spec-05 R6)`, and the
snapshot had 0 open fds.

**C69 — S6 synthesis, Part A** (`e11d7f1`). The memory can now generalise. See below.

## spec-07 Part A — synthesis (the capability that was missing)

The gap was the project's own stated weakness: 1,185 items held 1,185 facts and
nothing held "these 40 fixes share one root cause". A fact saves a lookup; a
synthesis saves a decision.

Design: syntheses are **items with tags** (`type:synthesis`, `synthesis-depth:N`,
`cites:<key>`), so the ladder, decay, the no-loss probe and the graph apply with
**no new machinery**. Code selects clusters and validates citations and depth; the
model only words the generalisation and names its sources. Written through
**`store_insight`** — the only write path that embeds and indexes.

```
310 tests pass / 0 fail (was 282) · integration_synthesis 12/12 · synthesis.rs unit 16/16
clippy 29 (= baseline) · fmt 141 (< HEAD 166)
F1 store_item instead of store_insight  -> acceptance test FAILS
F2 MIN_CITATIONS 3->1                   -> 3 citation controls FAIL
F4 R11 returning Ok                     -> 2 tests FAIL
```

**Part B (LLM wiring, the `synthesise` option, the probe example) is NOT built.**

## Errors I made today — the pattern is consistent

**C65** — I deployed the WRONG BINARY. The package is `agent-memory-server` but
`[[bin]] name = "amem"`, so `-p` builds a stale homonym; the unit came up `active`,
the sha matched my upload, `strings` found `lenient` — **every check passed** while
the bug persisted. The tell was `/v1/health` shrinking to `{"status":"ok"}`. **Verify
the swap by asking the running service what it is.** Use `deploy/deploy-amem.sh`.

**`cargo fmt --all`** — reformatted 38 unrelated files (the baseline is deliberately
unformatted). It happened a second time via `rustfmt` on the spec-07 files, which
pulled in 11 re-exported neighbours; both times detected by unexpected dirty files,
each diff read to confirm it was reflow only, and reverted.

**Two invalid diagnostics in this session alone**, both mine: F1's first three
mutations did not compile, and F2 first read as "no gap" because I tested the wrong
file. Same class as C65 — measuring the artefact I assumed rather than the one that
counts.

## Critical view of amem as it stands

**Good.** S0–S4 plus S6-Part-A are done, deployed and measured. Retention is a
falsified ladder; spec-06 made the usage counters drive decay; C53 and C55 closed
the two real retrieval defects — both found by measurement; there is now a nightly
gate that makes every future change a measured delta; and the memory can generalise.

**Weak.**
1. **S5 condense-before-evict is still unbuilt.** Decay *destroys* rather than
   compresses: "knowledge is not lost, ever" holds only because the 365-day grace is
   never swept in practice — a policy, not a mechanism.
2. **No provenance / supersession.** A synthesis is written once and never revised
   (deliberate: overwriting would erase what was believed before), but nothing yet
   records "we believed X until D, now Y, because Z".
3. **The gate measures REACHABILITY, not usefulness.** Stated in the gate's own
   header rather than hidden, but it is a real ceiling on what can be claimed.
4. **Two known defects reported and deliberately not fixed**: **C67** — the
   `plans_held` pattern this project cites as the anti-silent-drop exemplar is itself
   a silent drop (`consolidate.rs:1518`); **C68** — `apply_merge` writes via
   `store_item`, so merged content is never re-indexed and retrieval keeps serving
   the pre-merge text (the same class as C55).
5. **Operational:** disk at 93%; the backup prune logic has never actually pruned.

## Next session, in order

1. **spec-07 Part B** — LLM wiring (`impl ClusterSynthesiser for LlmEnhancer`), the
   `synthesise` option through MCP/cron/DTO, and the `synthesis_probe` example with
   its E0 instrument check. The spec is complete; Part A is green.
2. **S5 condense-before-evict** — the last structural gap, and only with the gate in
   place, since it is the change that *deletes* things.
3. **C67 / C68** — small, well-understood fixes; each deserves its own change and test.
4. **C54** — one size sample after a consolidation run.

## Rules that cost blood

1. Verify **the instrument can produce the baseline** before trusting a before/after (C63).
2. Verify the **corpus** by size before measuring (C62).
3. Verify the **swap by asking the running service**, not the file you uploaded (C65).
4. A mutation must **compile** to prove anything; and check it is testing the file that counts.
5. A passing falsification may measure the wrong thing.
6. Check the **result**, not the exit code (C50).
7. Never `cargo fmt --all` — and `rustfmt <file>` can still pull in re-exports (this bit twice today; check `git status` after).
8. `/projects/docs` is **not a git repo** — no undo (C60).
9. Orchestrator commits; workers never do.

## Sessions (resumable)

| who | session | purpose |
|---|---|---|
| sonnet | `1d0d8d9a-bbcc-4642-8dd0-8c4449339a8c` | C55 (in flight) |
| sonnet | `7cf66380-e50d-4c1f-a29a-5c7f80a367b5` | spec-06 implement/fix |
| opus 5.5 | `9b6ec16c-b8ad-499c-a69e-99aba1e006e5` | spec-06 review |
| opus | `7b83b91a-ea03-4a88-ad5e-26de9f616ea4` | spec-06 author |

## Rules that cost blood this session

1. Verify **the instrument can produce the baseline** before trusting a before/after.
2. Verify the **corpus** by size before measuring.
3. A mutation that fails to compile — or does not change behaviour — proves nothing.
4. A passing falsification may be measuring the wrong thing; ask what else could make it pass.
5. Check the **result**, not the exit code.
6. `/projects/docs` is **not a git repo** — no undo. Anchor-assert, write on full
   success, re-validate the table; never a regex that spans `\n` on a table (C60).
7. Orchestrator commits; workers never do.
