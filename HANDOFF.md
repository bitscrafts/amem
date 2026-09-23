# HANDOFF — amem

**Date**: 2026-09-23 (session close)
**Status**: GREEN — C55 CLOSED AND DEPLOYED; nothing in flight
**HEAD**: `227a5a7` · production `0.1.0+227a5a7` (`git_dirty=false`) · 1177 live items

## One-glance state

| | |
|---|---|
| repo | clean at `227a5a7`, 0 uncommitted |
| production | `0.1.0+227a5a7`, dirty=false, 1177 items, `amem.service` active |
| gates | **279 tests / 0 fail** · clippy **29** (= baseline) · fmt **165** (= baseline) |
| register | **65 rows** (C1–C65), 0 malformed |
| open | **C49** (cron decision, yours) · **C54** (watch) — C55 CLOSED |
| deploy script | `deploy/deploy-amem.sh` — use THIS (see C65) |

## C55 CLOSED — the residual was a QUERY PARSER BUG, not ranking

The register said the ~7% unreachable residual was a **ranking** problem and
pointed at per-term IDF boosting. **That hypothesis was wrong.** Measuring it
found a different defect underneath:

`QueryParser::parse_query` is **strict**. A term containing a bare `:` is read as a
`field:value` qualifier — or, with 2+ colons, fails the grammar outright — and the
parse error aborts the **ENTIRE query** instead of that one clause. Both shapes are
REAL corpus content:
```
pair:amem-hold/3d5fdba9a354419e      (a conflict-hold tag)
t20260916_034614_91d59f:...:...      (an activity-row key)
```
So any query containing such a token returned **nothing at all**. Measured on the
live service before the fix: every colon query → **HTTP 500, 0 results**;
`conflict-hold` alone → 200, 5 results.

**FIX** (`227a5a7`): `parse_query_lenient` — an unparseable clause matches nothing
on its own instead of erroring the query.

```
BEFORE  hit=646 unreachable=491 (41.79%)  mean_hit_rank 2.8065  query_errors 297
AFTER   hit=891 unreachable=196 (16.68%)  mean_hit_rank 2.4770  query_errors   0
```
The `c55_decompose` pass established **0 were absent from the index and 0 were a
genuine rank loss** — all 297 were this one parser failure. That is why C53's
AND-first fix (correctly rejected) could never have helped: the cause was never
dilution.

Verified in production after deploy: all four colon queries 500 → **200**.
Falsified independently: reverting to strict parsing fails the new test.

## C65 — I deployed the WRONG BINARY, and only health's SHAPE revealed it

The package is `agent-memory-server` but its `[[bin]] name = "amem"`, so
`cargo build -p agent-memory-server` emits **two** artifacts, including a **stale
`agent-memory-server` from 2026-09-20**. I installed the wrong one. The unit came
up `active`, the sha matched my upload, and `strings` even found `lenient` in the
binary — **every check passed** — while the colon bug kept returning 500.

The tell: `/v1/health` had silently shrunk from `{build, mounts, store, ...}` to
`{"status":"ok"}`. I was serving a three-day-old build.

**Rule: verify the swap by asking the RUNNING SERVICE what it is** — sha equality
proves the upload, not the target. Use `deploy/deploy-amem.sh` (built `--bin amem`
and asserts `build_id` contains the HEAD sha).

## Critical view of amem as it stands

**Good.** S0–S4 done, deployed and measured. Retention is a hardened, falsified
ladder; spec-06 made the usage counters actually drive decay; C53 + C55 closed the
two real retrieval defects, both found by measurement rather than code-reading. The
graph is correct and nearly free.

**Weak.**
1. **S5/S6/S7 unbuilt.** Nothing condenses before eviction (decay *destroys*
   rather than compresses — 365-day grace makes that a policy, not a mechanism);
   nothing synthesises (1,177 items hold 1,177 facts, and nothing holds "these 40
   fixes share one root cause").
2. **`no_loss_probe` measures REACHABILITY, not USEFULNESS.** An item can be
   reachable and wrong. The harness has no precision measure and effectively never
   exercises the vector lane (MockEmbedder dim=8 — C63).
3. **No provenance / supersession.** "We believed X until D, now Y, because Z" is
   the artifact worth keeping, and it is not recorded.
4. **Operational maturity thin** — one host, one process; the backup prune logic
   has still never actually pruned; `crates/core/_tmp` leaked **7.3 GB** of test
   debris in a gitignored directory (C64) until it was cleaned today.

## Next session, in order

Full plan: `docs/04-development/2026-09-24-amem-dispatch-plan.md`.

1. **CI no-loss gate** — cheap, highest leverage: a nightly job that fails loudly
   when the unreachable rate rises. Converts every future change into a measured delta.
2. **S6 synthesis** (spec-07: opus → sonnet → opus review) — the real missing capability.
3. **S5 condense-before-evict** — only after the gate exists.
4. **C64** — fix the test-helper leak (use `tempfile::TempDir`, or `std::env::temp_dir()`).
5. **C49** — one line from you: `0 4 * * *` or `CRON_TZ=UTC`.

## Rules that cost blood

1. Verify **the instrument can produce the baseline** before trusting a before/after.
2. Verify the **corpus** by size before measuring (C62).
3. **Verify the SWAP by asking the running service**, not the file you uploaded (C65).
4. A mutation that fails to compile — or does not change behaviour — proves nothing.
5. A passing falsification may measure the wrong thing; ask what else could make it pass.
6. Check the **result**, not the exit code (C50).
7. Never `cargo fmt --all` in this repo — the fmt baseline is *unformatted* (165).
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
