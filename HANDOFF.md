# HANDOFF — amem

**Date**: 2026-09-23 (session close)
**Status**: GREEN — three items closed today; nothing broken
**HEAD**: `590cb03` · production `0.1.0+227a5a7` (`git_dirty=false`) · 1179 live items

## One-glance state

| | |
|---|---|
| repo | clean at `590cb03`, 0 uncommitted |
| production | `0.1.0+227a5a7`, dirty=false, 1179 items, `amem.service` active |
| gates | **282 tests / 0 fail** · clippy **29** (= baseline) · fmt **166** (<= HEAD 168) |
| register | **66 rows** (C1–C66), 0 malformed |
| open | **C49** (cron decision, yours) · **C54** (watch) |
| gates/specs | no-loss gate LIVE in cron `45 3 * * *` |

## Three items closed today

**C55 — the residual was a QUERY PARSER bug, not ranking** (`227a5a7`, deployed)
The register blamed ranking and pointed at IDF boosting. Wrong. `parse_query` is
strict, so a term containing `:` (`pair:amem-hold/...`, `t20260916_...:...:...`)
aborted the **entire query** instead of that clause. Live before: every colon
query → **HTTP 500**. Fixed with `parse_query_lenient`.
```
41.79% -> 16.68% unreachable · query_errors 297 -> 0 · mean rank 2.81 -> 2.48
0 were absent from the index, 0 were a rank loss — all 297 were this one failure
```

**C66 — the no-loss promise is now ENFORCED, not observed** (`59f8803`, in cron)
`no_loss_probe` existed but only a human could run it; the C55 bug proved that
was not enough. Now: `no_loss_gate.rs` (real FastEmbed embedder, not a mock —
C63), `deploy/no-loss-gate.sh` (copies the store, 4 distinct exit codes so a
crashing probe cannot read as a pass), and `deploy/no-loss-gate-selfcheck.sh`
which **proves the gate can fail** (6 cases, stub probes, milliseconds).
```
first real run: unreachable_rate = 0.1298 (1179 items, 15s) · threshold 0.17
cron: 45 3 * * * — after consolidation (0 3) and backup (30 3)
```

**C64 — the test-workspace leak** (`590cb03`)
`tmp_workspace` created a directory per call and never removed it: **4,558 dirs /
7.3 GB** in a **gitignored** directory, `/projects` at 93%. Rate measured (~1 GB
per suite-session), then fixed with a process-exit sweep (`atexit` registry). A
`Drop` guard was rejected with reasoning: several `make_memory()` helpers return
only the constructed value, so a guard would delete the dir the moment the helper
returned. Proven by measurement: **3 consecutive full suites → 282 pass / 0 fail,
0 directories left each time.**

## C65 — I deployed the WRONG BINARY, and only health's SHAPE revealed it

The package is `agent-memory-server` but its `[[bin]] name = "amem"`, so
`cargo build -p agent-memory-server` emits **two** artifacts, including a stale one
from 2026-09-20. I installed the wrong one. The unit came up `active`, the sha
matched my upload, `strings` found `lenient` — **every check passed** while the
colon bug persisted. The tell: `/v1/health` had shrunk from
`{build, mounts, store, ...}` to `{"status":"ok"}`.

**Use `deploy/deploy-amem.sh`** — builds `--bin amem` and asserts `build_id`
contains the HEAD sha. **Verify the swap by asking the RUNNING SERVICE what it is.**

## Critical view of amem as it stands

**Good.** S0–S4 done, deployed, measured. Retention is a falsified ladder; spec-06
made the usage counters actually drive decay; C53 and C55 closed the two real
retrieval defects — both found by measurement, not code-reading; and now there is
a nightly gate that makes every future change a measured delta.

**Weak.**
1. **S5/S6/S7 unbuilt — the real missing capability.** Nothing condenses before
   eviction (decay *destroys* rather than compresses), and nothing generalises:
   1,179 items hold 1,179 facts, and nothing holds "these 40 fixes share one root
   cause". A fact saves a lookup; a synthesis saves a decision.
2. **The gate measures REACHABILITY, not USEFULNESS.** An item can be reachable
   and wrong. Stated in the gate's own header rather than hidden, but it is a real
   ceiling on what can be claimed.
3. **No provenance / supersession.** "We believed X until D, now Y, because Z" is
   the artifact worth keeping, and it is not recorded.
4. **Operational maturity thin** — one host, one process; the backup prune logic
   has never actually pruned; disk is at 93%.

## Next session, in order

Full plan: `docs/04-development/2026-09-24-amem-dispatch-plan.md`.

1. **S6 synthesis** — spec-07: opus authors → sonnet implements → opus 5.5 reviews.
   Brief ready at `/projects/_tmp/amem-s6-synthesis-spec-brief.md`.
2. **S5 condense-before-evict** — after S6, and only with the gate in place, since
   it is the change that *deletes* things.
3. **C49** — one line from you: `0 4 * * *` or `CRON_TZ=UTC`.
4. **C54** — one size sample after a consolidation run.

## Rules that cost blood

1. Verify **the instrument can produce the baseline** before trusting a before/after (C63).
2. Verify the **corpus** by size before measuring (C62).
3. Verify the **swap by asking the running service**, not the file you uploaded (C65).
4. A mutation that fails to compile — or does not change behaviour — proves nothing.
5. A passing falsification may measure the wrong thing; ask what else could make it pass.
6. Check the **result**, not the exit code (C50).
7. Never `cargo fmt --all` (baseline is *unformatted*; it rewrites ~38 files). Use `rustfmt <file>`.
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
