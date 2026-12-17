# amem — spec-19: the daily status must not report a failed night as ok
#: depends=- status=done block=-

- **Project**: `/projects/amem`
- **Priority**: the re-review's highest-ranked next step after spec-14: the diagnostic is now preserved, but
  nothing *tells anyone*, so a failed night still reads as a good one.
- **Status**: DONE — committed 20260928T042513Z · *(lifecycle: SPECIFIED → IN PROGRESS → IMPLEMENTED — awaiting
  review → RE-REVIEWED → DONE)*
- **Source**: `docs/04-development/2026-09-27-amem-whole-codebase-review-and-improvement-report.md` §F1, and the
  re-review verdict of 2026-09-28 (`/projects/_tmp/amem-research/opus-review-20260928T031449Z.json`), which
  confirmed the gap and called this "a one-line change that closes the alerting half of F1".
- **Depends-on**: spec-14 (the preserved error body this status is meant to point at). Landed `5764334`.

## Verified Premises

1. **The status judges the last run by mtime alone.** CONFIRMED `deploy/cron/amem-daily-status.sh:44,47-58`:
   `verdict()` returns `OK` when `NOW - mtime < 90000`, and the consolidation block reads
   `LAST=$(tail -1 "$SUM")` **only** to mine counters via `num "$LAST" archived|merged|call_failures`
   (`:45,53`). Nothing inspects whether the last line reports a failure, so an ERROR night prints
   `amem/cron: consolidation OK — 3h ago; archived=? merged=? call_failures=?`.
2. **A failed night's summary line is distinguishable.** CONFIRMED `deploy/cron/amem-consolidate-cron.sh`
   (spec-14, `5764334`): on non-200 it appends
   `<UTC ts> ERROR: consolidate HTTP <code> (opts=…); body preserved at <path>` to the same summary file.
3. **The preserved body exists and is findable.** CONFIRMED spec-14: bodies are
   `$STATE/consolidate-error-<UTC ts>-<pid>.body`, pruned to the newest 10 (`ERROR_BODY_KEEP`).
4. **`STATE`/`DATA` are not overridable.** CONFIRMED `deploy/cron/amem-daily-status.sh:32-33`:
   `STATE=$HOME/.local/state/amem`, `DATA=$HOME/.local/share/amem`. Without overrides a hermetic test of this
   script requires faking `$HOME`, which the sibling consolidate script does not need because it takes
   `AMEM_STATE_DIR` — hence R3.
5. **Nothing else alerts.** CONFIRMED by the re-review: `deploy/cron/consolidate-health.sh:70` writes only to
   its own log, and `docs`/`HANDOFF` carry no consolidation alert.

## Requirements

### Functional

- **R1** — when the **last line** of `$STATE/consolidation-summary.log` reports a failure, the consolidation
  line must report the **failure**, not `OK`. A failure line is one matching
  `^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:]+Z ERROR:` (spec-14's format). The verdict must become `FAILED` (keeping
  the `— <age> ago` clause), and the HTTP code must appear when the line carries one (`HTTP <code>`).
- **R2** — when the run failed and at least one `$STATE/consolidate-error-*.body` exists, the line must name
  the **newest** one by path, so the reader can open the diagnostic without hunting.
- **R3** — `STATE` and `DATA` must accept environment overrides (`${AMEM_STATE_DIR:-…}`, `${AMEM_DATA_DIR:-…}`),
  matching `deploy/cron/amem-consolidate-cron.sh:49-50`. Behaviour with no overrides is **unchanged**.

### Non-Functional

- **N1** — **existing behaviour must not change** beyond the above: the backup, no-loss, service, disk and
  hook sections and their output lines stay byte-identical, and a **successful** night still prints `OK` with
  its counters. Nothing in this spec may touch the consolidation itself, the cron, or any Rust source.
- **N2** — the script stays a POSIX-shell script with no new dependency, no new tool, and no network call.
- **N3** — it must not become an alarm that always fires: the failure verdict applies **only** to a real
  failure line, never to an absent/rotated summary or an old-but-successful run.

## Architecture

```
consolidation-summary.log (last line)
        │
        ├── "... ERROR: consolidate HTTP 500 …; body preserved at <path>"   → FAILED + code + body path   (R1,R2)
        └── "... consolidated … archived=… merged=… call_failures=…"        → OK   + counters (unchanged)  (N1)

verdict(): mtime-based staleness   →  unchanged (still detects MISSED(>25h))
new:       last-line-based failure  →  FAILED (<age> ago) …          ← the added verdict
```

**Key decision — the added signal is the last line, not the counters.** The tempting alternative is to infer
failure from `call_failures>0`. **Rejected**: `call_failures` can be non-zero on a run that completed its work
(the field counts transient LLM call retries), so it would alarm on healthy nights (violating N3) and would
still miss a hard 500 whose line carries no counters at all. The explicit `ERROR:` marker that spec-14 now
writes is the one unambiguous signal, and it exists precisely because spec-14 put it there.

**What this spec is not.** It is not the alerting *channel* (no mail/Telegram/webhook — that is a later
decision, and `daily-status` is the surface the user already reads). It does not diagnose the 500 — that is the
`M0` reproduction and the `05:00 UTC` body read. It does not change the cron or the service.

## TDD Contract

| id | test | given | expects |
|----|------|-------|---------|
| R1 | `checks/19-status-reports-failure.sh` case `failed` | stub summary whose last line is `… ERROR: consolidate HTTP 503 (opts=…); body preserved at <path>` at mtime now, plus one `.body` file | the consolidation line contains `FAILED` and `503`; it does **not** contain `OK` |
| R1-CONTROL | same script, case `ok` | stub summary whose last line is a success line with counters | the line contains `OK` and the counters; it does **not** contain `FAILED` |
| R2 | same script, case `failed` | two bodies, older + newer | the line names the **newer** path |
| R3 | same script, case `override` | run with `AMEM_STATE_DIR`/`AMEM_DATA_DIR` pointing at a temp tree | all of the above work with no `$HOME` faking |
| N1 | same script, case `regress` | a full run in the stub tree, exit code + line count of the other sections | exit 0; backup/service/disk lines present and unchanged in shape |

**The requirement a plausible implementation satisfies in appearance only**: printing `FAILED` **unconditionally**
(or whenever the summary mtime is stale) — it would pass the `failed` case and the control only by luck.
R1-CONTROL is the test that catches it, and case `ok` must be asserted with a *fresh* mtime so it cannot pass
on staleness.

## Exit Criteria

- [ ] `cd /projects/amem && bash specs/checks/19-status-reports-failure.sh` — all five cases pass (failed, ok, newer body, override, regress)
- [ ] `cd /projects/amem && grep -c 'AMEM_STATE_DIR' deploy/cron/amem-daily-status.sh` — prints `1` (R3)
- [ ] `cd /projects/amem && grep -c 'ERROR:' deploy/cron/amem-daily-status.sh` — prints at least `1` (R1: the failure line is actually inspected)
- [ ] `cd /projects/amem && bash -n deploy/cron/amem-daily-status.sh` [guard] — syntax OK
- [ ] `cd /projects/amem && [ "$(git diff --name-only -- crates/ | wc -l)" = "0" ]` [guard] — prints nothing and exits 0 only while no Rust file is touched (N1); note a bare `wc -l` would always exit 0 and prove nothing
- [ ] `! git -C /projects/amem diff --name-only | grep -qE '^deploy/cron/amem-consolidate-cron\.sh$'` [guard] — nothing changed the consolidation cron (N1); the negative form is required because a bare `grep -c` exits 1 when the count is 0, which would make this guard fail on a clean baseline

**Criterion rules:** the first backticked span is the command. Acceptance criteria fail on the
pre-implementation tree (the check script does not exist; `AMEM_STATE_DIR` and `ERROR:` do not appear in the
status script). `[guard]` criteria hold before and after.

## Guardrails

- **G1** — do not edit this spec or its check script; report a wrong premise instead of working around it.
- **G2** — do not commit, push, deploy, or restart anything; this change is landed by the orchestrator.
- **G3** — do not weaken, skip, or delete a test; no `set +e`, no swallowed exit codes.
- **G4** — do not touch `deploy/cron/amem-consolidate-cron.sh`, `deploy/systemd/*`, or any Rust source (N1).
- **G5** — do not invent an alerting channel (N2): no mail, no webhook, no new tool.
- **G6** — if the failure-line format does not match premise 2 in the tree, **stop and report** — do not
  derive the marker from a guess.

## Error handling expectations

- An absent or empty summary must keep the current `!! NO summary log` line and add nothing (N3).
- A rotated summary (last line belongs to a different night) must be judged by its own line, not by mtime
  alone — if the line is an ERROR line, it is a failure regardless of age.

## Rollback

Revert `deploy/cron/amem-daily-status.sh` to its previous revision and reinstall it on host
(`~/.local/bin/amem-daily-status.sh`). No data, store, service, or cron change is involved, so rollback is a
one-file copy with no restart.
