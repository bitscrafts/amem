# amem — spec-20: the failure alert must survive repeated failures
#: depends=- status=done block=-

- **Project**: `/projects/amem`
- **Priority**: **HIGH.** The alert added by spec-19 goes **silent after ten failures** — precisely the prolonged
  outage it exists to catch. Found by the verification review, demonstrated end to end, and confirmed here by
  reading the two scripts.
- **Status**: DONE — committed 20260928T050111Z · *(lifecycle: SPECIFIED → IN PROGRESS → IMPLEMENTED — awaiting review → RE-REVIEWED → DONE)*
- **Source**: `/projects/_tmp/amem-research/opus-review-result-20260928T043210Z.md` (verification review, 2026-09-28), register row C126.
- **Depends-on**: spec-19 (`19bc865`) and spec-14 (`5764334`) — both landed.

## Verified Premises

1. **The cron writes `INFO:` lines to the summary AFTER the ERROR line.** CONFIRMED
   `deploy/cron/amem-consolidate-cron.sh:152-155`: on a non-200 it appends the `ERROR: … body preserved at …` line,
   then calls `prune_error_bodies`, whose loop appends `INFO: pruned old error body …` to the **same** file
   (`:77-88`, `:84`).
2. **The status judges only the last line.** CONFIRMED `deploy/cron/amem-daily-status.sh:50` (`LAST=$(tail -1)`)
   and `:54` (the `ERROR:` match). So when prune lines follow, the match fails and the code falls through to the
   mtime path — `verdict()` returns `OK` for a summary written seconds ago.
3. **Ten bodies therefore hide every later failure.** CONFIRMED by the reviewer's end-to-end loop: with
   `ERROR_BODY_KEEP=10`, nights 1–10 read `FAILED … HTTP 500`, night 11 reads
   `OK — 0m ago; archived=? merged=? call_failures=?`. The 10 need not be consecutive; any mix of failures counts.
4. **A summary of only `INFO:` lines also reads OK.** CONFIRMED by the same reasoning (`tail -1` is an INFO line,
   nothing matches `ERROR:`).
5. **The check could not see any of this.** CONFIRMED `specs/checks/19-status-reports-failure.sh`: it writes the
   summary lines **by hand**, so it never exercises the cron's prune-then-append ordering. This is the gap that let
   the defect through, and R5 exists because of it.

## Requirements

### Functional

- **R1** — the status must decide from the most recent **run line**, defined as a line matching either
  `^<ts> ERROR:` or a counter line (one containing `archived=`). Lines that are neither (in particular `INFO:`
  lines) are **skipped when scanning backwards** from the end of the file. With this, a failure followed by any
  number of prune lines still reports `FAILED`.
- **R2** — when the most recent run line is an `ERROR:` line, the output keeps spec-19's behaviour exactly:
  `FAILED — <age> ago`, plus `HTTP <code>` when present, plus `body preserved at <newest .body>` when one exists.
- **R3** — when the most recent run line is a counter line, the existing `OK`/`MISSED(>25h)` + counters output is
  unchanged (`N1`), and the age is still taken from the summary file's mtime.
- **R4** — the cron must stop writing prune `INFO:` lines **after** the ERROR line: in the non-200 branch the prune
  runs **before** the ERROR line is appended, so `tail -1` is the ERROR line for every consumer, not just for this
  script. The prune must still happen on every failure (it is the retention rule), and its `INFO:` lines must still
  be written somewhere visible (the summary is fine — they just must not be the last line).
- **R5** — the check script must drive the **real cron script**, not hand-written summary text: at least one case
  must cause N+1 consecutive failures through `deploy/cron/amem-consolidate-cron.sh` against a stub that returns
  500, with `AMEM_CONSOLIDATE_ERROR_KEEP` set small enough that pruning triggers, and assert the status still
  reports `FAILED` for the final night.

### Non-Functional

- **N1** — nothing else changes: the backup/service/disk/hook sections and every existing output line stay
  byte-identical; a genuine success still reads `OK` with counters.
- **N2** — POSIX shell only, no new dependency, no network call, no Rust change.
- **N3** — no false alarms: an old-but-successful night, an empty file, and a file with only `INFO:` lines must each
  produce a truthful line (see the TDD contract for which is which) — never `FAILED`, and never a silently blank
  success.

## Architecture

```
consolidation-summary.log (tail)          status decision
  ... consolidated … archived=… merged=…    → last RUN line = counter  → OK/MISSED + counters   (R3)
  <ts> ERROR: consolidate HTTP 500 …        → last RUN line = ERROR    → FAILED + code + body   (R2)
  <ts> INFO: pruned old error body …   ← skipped when scanning back  (R1)   ← and R4 stops the
                                                                               cron writing these last
```

**Key decision — scan for the last *run line* rather than reorder only.** Reordering the cron's writes alone (R4)
fixes today's shape but leaves the status depending on write order forever; a backwards scan for the last
`ERROR:`-or-counter line is robust to any future line the cron learns to write. Both are required: R1 makes the
status correct, R4 makes `tail -1` meaningful for **every other consumer**.

## TDD Contract

| id | case (in `specs/checks/20-status-survives-repeat-failures.sh`) | given | expects |
|----|------|-------|---------|
| R5 | `repeat-failures` | **the real cron script** run 11× against a 500 stub, `ERROR_KEEP=10`, into a temp state dir | the status prints `FAILED` and `HTTP 500` — **not** `OK` (this is the case that must fail today) |
| R1 | `info-tail` | a summary whose last line is `<ts> INFO: pruned old error body …`, preceded by an ERROR line | `FAILED`, not `OK` |
| R4 | `order` | the real cron script's non-200 path | the ERROR line is the **last** line of the summary; the prune `INFO:` lines precede it |
| R3 | `ok-control` | a fresh summary ending in a counter line | `OK` + counters present (unchanged) |
| N3 | `only-info` | a summary containing only `INFO:` lines | neither `FAILED` nor a false `OK` with counters — it must say the run line is unrecognised |
| N3 | `stale-ok` | a counter line older than 25 h | `MISSED(>25h)`, unchanged |
| N1 | `regress` | a full status run in a stub tree | exit 0; the backup/service lines present and unchanged in shape |

**The requirement a plausible implementation satisfies in appearance only**: making the status *always* report
`FAILED` when any `ERROR:` line exists anywhere in the file. It passes `repeat-failures` and `info-tail`, but it
cannot distinguish tonight from last week — `ok-control` and `stale-ok` catch it, and both must be asserted with a
**fresh** mtime so they cannot pass on staleness.

## Exit Criteria

- [ ] `cd /projects/amem && bash specs/checks/20-status-survives-repeat-failures.sh` — all seven cases pass
- [ ] `! grep -q 'LAST=$(tail -1' deploy/cron/amem-daily-status.sh` — the status no longer judges only the final line (R1); the old form is what made an `INFO:` prune line look like a good night
- [ ] `cd /projects/amem && bash -n deploy/cron/amem-daily-status.sh && bash -n deploy/cron/amem-consolidate-cron.sh` [guard] — both syntax OK
- [ ] `cd /projects/amem && [ "$(git diff --name-only -- crates/ | wc -l)" = "0" ]` [guard] — no Rust touched (N2)
- [ ] `! git -C /projects/amem diff --name-only | grep -qE '^(deploy/cron/amem-backup\.sh|deploy/systemd/)'` [guard] — nothing else in the deploy surface changed

**Criterion rules:** the first backticked span is the command. Acceptance criteria fail on the
pre-implementation tree (the check script does not exist; the R1/R4 shapes are absent). `[guard]` criteria hold
before and after.

## Files to modify

| file | change |
|------|--------|
| `deploy/cron/amem-daily-status.sh` | R1–R3: the backwards scan for the last run line |
| `deploy/cron/amem-consolidate-cron.sh` | R4: prune before the ERROR line is appended |
| `specs/checks/20-status-survives-repeat-failures.sh` | R5 + the cases above (new) |

## Guardrails

- **G1** — do not edit this spec or the check's expectations; report a wrong premise instead.
- **G2** — do not commit, push, deploy, restart a service, or write to live data.
- **G3** — do not weaken, skip, or delete a test; no `set +e`; no swallowed exit codes. The check must run the
  **real** cron script for `repeat-failures` — hand-writing the summary lines is the exact shortcut that hid this
  defect (premise 5).
- **G4** — do not change the cron's exit codes or its retention rule (`ERROR_BODY_KEEP` default 10).
- **G5** — if the real cron script cannot be driven hermetically (its paths or its `curl` cannot be redirected),
  **stop and report** rather than falling back to hand-written summary text.

## Error handling expectations

- A summary whose last run line is `ERROR:` but which carries no `HTTP <code>` (the `mv`-failure branch) must still
  report `FAILED`.
- An empty or absent summary keeps `!! NO summary log — has never completed`.
- A read error on the summary must not be reported as `OK`.

## Rollback

Revert both scripts to `19bc865` and reinstall the status script into `~/.hermes/scripts/amem-daily-status.sh`
(backup pattern in `/projects/_tmp/install-daily-status.sh`). No store, service, timer, or data change is involved.
