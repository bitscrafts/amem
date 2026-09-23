# HANDOFF — amem

**Date**: 2026-09-23 (session close)
**Status**: GREEN — spec-06 committed AND deployed; nothing broken, nothing in flight except C55
**HEAD**: `d343178` · production `0.1.0+d343178` (`git_dirty=false`) · 1155 live items

## One-glance state

| | |
|---|---|
| repo | clean at `d343178`, 0 uncommitted |
| production | `0.1.0+d343178`, dirty=false, 1155 items, systemd `amem.service` active |
| gates | **278 tests / 0 fail** · clippy **29** (= baseline) · fmt **165** (< HEAD 167) |
| register | **63 rows** (C1–C63), 0 malformed |
| open | **C55** (ranking, in flight) · **C49** (cron decision, yours) · **C54** (watch) |
| cron safety net | `aa3ab9f9a4b2` fires 2026-09-23T09:05Z, resumes sonnet session `1d0d8d9a` |
| backups | nightly `30 3 * * *` host-local Europe/London; 9 generations |
| graph | derived from `ITEMS` at startup — 1155 items, ~1,044,688 edges |

## What landed this session

**spec-06 — usage-driven retention (`d343178`), COMMITTED AND DEPLOYED.**

The gap: usage counters were recorded, persisted and exposed over REST — and
**never read**. Decay keyed on `metadata.timestamp` (age since *write*), so a
memory read daily decayed exactly like one never opened. spec-04 was inert.

The fix: one shared `search::decay_inputs` drives **both** ranking (`memory.rs`) and
archival (`consolidate.rs`), so the two sites cannot disagree on the clock.
`UsageRecord` schema deliberately **unchanged** (bincode — a new field would poison
every USAGE row and break the flush permanently).

Deployed the C53 way (build at clean HEAD, retire old binary, verify the NEW one is
serving): `0.1.0+d343178`, rollback `amem.rollback-s6-20260923T043638Z` (retired by
`mv`).

**Gates:** 278 pass / 0 fail · clippy 29 · fmt 165.

**Also closed this session:** C48 (graph lane — measured, does NOT ship), C53
(deployed earlier, 11.7% → 6.8% unreachable), C56, C57, C58, C59.

## The register was reconciled — 4 rows were stale

Reconciling the session-start gap list against the code found **two of the eight
"gaps" were not gaps**, and four status cells still said OPEN/IN FLIGHT for work
that had reached done-or-superseded:

* **G6 (`plans_held` has no review surface) was NEVER TRUE** — it is in the wire DTO
  (`routes/consolidate.rs:76,122`). Written from an earlier reading, never re-checked.
* C48 was closed (lane rejected on measurement) — that must not be re-litigated
  without beating **6.9%**.

Reconciliation: `docs/04-development/2026-09-23-amem-gap-reconciliation.md`.

## Two traps found in the MEASUREMENT path (both mine)

**C62 — the stale store.** Two valid-looking stores exist on the host:
```
NATIVE    /home/mvcorrea/.local/share/amem/data/rest    17,379,328 B  <- authoritative
RETIRED   .../on-research/experiments/agent-memory/data   8,957,952 B  <- pre-doubling
```
`8,957,952` is exactly the C54 pre-doubling size — a **different corpus** with a
valid-looking filename. Rule: **verify by size before measuring** (`17379328` or
larger; `8957952` = stale). Copy `fulltext/` too or keyword search is empty.

**C63 — an incommensurable baseline.** My brief told the worker to beat
`6.8% unreachable`. That came from probing the **live service** (real embedder,
dim 384). The example harness runs **`MockEmbedder(dim=8)`** — 8 dims of noise, whose
vector lane carries no signal — so it **cannot** produce 6.8%. Only the **delta** on
one fixed corpus is meaningful. Corrected in `_tmp/amem-c55-resume.md`.

Both were caught by the worker refusing to accept a number that did not reproduce,
which is the behaviour the briefs now ask for explicitly.

## Critical view of amem as it stands

**Good.** S0–S4 of the roadmap are done, deployed and measured: archive grace,
`pinned`, the per-kind half-life ladder, the `USAGE` table, the measurement harness,
and now usage-driven retention. The graph is correct and nearly free (was 1.46 GB
and 9–12 min/night with no reader). Retention hardening is falsified, not assumed.

**Weak — the honest list.**
1. **The retrieval value is still unproven.** The graph now has a *measured*
   negative (6.9%), which is progress, but nothing demonstrates that any ranking
   decision helps a real query. `no_loss_probe` measures **reachability, not
   usefulness** — an item can be reachable and wrong. This is the project's main
   debt: **more mechanism than measurement.**
2. **S5/S6/S7 unbuilt.** Nothing condenses before eviction (decay *destroys*
   rather than compresses — the 365-day grace makes that a policy, not a
   mechanism); nothing synthesises (1,155 items hold 1,155 facts and nothing holds
   "these 40 fixes share one root cause").
3. **No provenance / supersession.** "We believed X until D, now Y, because Z" is
   the artifact worth keeping, and it is not recorded.
4. **Operational maturity still thin** — one host, one process; backups real but the
   prune logic has never actually pruned.
5. **The corpus is dominated by its own activity ledger** — ephemera and durable
   rules share a table; the ladder mitigates, it does not fix.

## Next session, in order (full plan: `docs/04-development/2026-09-24-amem-dispatch-plan.md`)

1. **C55** — check `cronjob list`; the cron may already have landed it.
2. **CI no-loss gate** — cheap, highest leverage: a nightly job that fails loudly
   when the unreachable rate rises converts every future change into a measured delta.
3. **S6 synthesis** (spec-07: opus → sonnet → opus review) — the real missing capability.
4. **S5 condense-before-evict** — only after the no-loss gate exists.
5. **C49** — one line from you: `0 4 * * *` or `CRON_TZ=UTC`.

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
