# amem — spec-14: consolidation failures must be visible (log the API error, keep the body)
#: depends=- status=done block=-

- **Project**: `/projects/amem`
- **Priority**: the nightly consolidation has returned HTTP 500 on the last two nights (2026-09-26, 2026-09-27) and **the evidence was destroyed both times**, so the cause is still unknown while the store goes unmaintained.
- **Status**: DONE — committed 20260928T030102Z · *(lifecycle: SPECIFIED → IN PROGRESS on dispatch → IMPLEMENTED — awaiting review → DONE after the orchestrator commits and updates HANDOFF.md)*
- **Source**: `opus-review` → `docs/04-development/2026-09-27-amem-whole-codebase-review-and-improvement-report.md` §F1 + §2.7 P1b, filed 2026-09-27
- **Depends-On**: none
- **Owner of judgement**: the orchestrator (this file). **Executor**: sonnet — implement §Requirements exactly, run every Exit Criterion, do **NOT** commit, do **NOT** edit this spec.
- **Read first, in this order**: the report §F1, `deploy/cron/amem-consolidate-cron.sh:100-130`, `crates/server/src/error.rs:40-64`

## Verified Premises

Both CONFIRMED by reading on 2026-09-27 (HEAD `ad54c97`):

- **CONFIRMED** `crates/server/src/error.rs:47-62` — `ApiError::into_response()` maps the error to a status and a JSON body and **calls no logging macro**: the file has no `tracing`/`log` call in that function. A 500 leaves no server-side record of the error text.
- **CONFIRMED** `deploy/cron/amem-consolidate-cron.sh:111-116` — on a non-200 the script writes a summary line, echoes to stderr, then `rm -f "$part"` — **the response body (the only diagnostic the service produced) is deleted**.
- **CONFIRMED** (from the report, [V]) lnx `~/.local/state/amem/consolidation-summary.log` — `2026-09-26` and `2026-09-27` both `ERROR: consolidate HTTP 500 (opts=…)`; `consolidate-health.log` says `ERROR: summary line has no recognizable counters`; the JSON report has `null` counters.
- **CONFIRMED** the nightly OPTS contain `"synthesise":true` and the failure begins ~130 s in, after `LLM enhancer active` — synthesis is the prime suspect but **the cause is NOT established**; this spec does not presume it.

## Overview

`amem` promises knowledge is never lost, and its nightly maintenance is the mechanism that keeps the promise
workable. For two consecutive nights that maintenance has failed and **nothing recorded why**: the service does
not log API errors, the cron wrapper deletes the error body, the health checker writes to a file nobody reads,
and the metrics series records `null`. Every future failure will be equally invisible. This spec makes failures
visible and preserves the diagnostic, on the host and in the service. It changes no consolidation behaviour.

## Requirements

### Functional

- **R1 (server-side visibility)**: every response built by `ApiError::into_response()` with status ≥ 500 emits
  one structured error log line containing the status and the error text, through the existing `tracing` setup.
  No behaviour change for < 500 responses.
- **R2 (keep the diagnostic)**: on a non-200 from `POST /v1/memory/consolidate`, the cron wrapper **preserves**
  the response body at `$STATE_DIR/consolidate-error-<UTC timestamp>.body` (mode 600), and the summary line
  names that file. It must not delete the body. The existing non-JSON-on-200 handling keeps its behaviour.
- **R3 (bounded)**: at most the last 10 preserved bodies are kept (delete the oldest first), so this cannot fill
  the disk. The retention action is logged with the file it removes.

### Non-Functional

- **N1**: the consolidation request path and its response shape are unchanged; a 200 body is byte-identical.
- **N2**: no new dependency (use the `tracing` already in the server, and shell `mv`/`ls` in the script).
- **N3**: gates stay at ZERO: `cargo xtask lint`/`fmt` 0 findings, `cargo xtask test` green, and the script
  stays valid under `bash -n`.
- **N4**: nothing is written to the live store or the live service by this change; all runs use a **copy**.

## Architecture

```
client ──POST /v1/memory/consolidate──► handler ──Err(ApiError)──► into_response()
                                                                   ├─ map status (unchanged)
                                                                   ├─ NEW: if status >= 500 { tracing::error! }
                                                                   └─ JSON body (unchanged)
deploy/cron/amem-consolidate-cron.sh ──► curl -o $part
                                          ├─ 200 → validate JSON → report   (unchanged)
                                          └─ non-200 → NEW: mv $part → consolidate-error-<ts>.body
                                                       summary names the file; prune to last 10
```

**Key decision — fix the instrument, not the suspect.** The report's prime suspect (synthesis) is **not**
presumed here: the first job is to stop destroying evidence. Rejected alternative: "turn `synthesise:false` off
to make the 500 go away" — that hides the defect, keeps the maintenance incomplete, and loses the diagnosis.

**What this spec is not**: not the root-cause fix, not a change to consolidation, not a deploy (the host copy
of the script is installed in the deploy step below, not by the worker).

## Files to modify

| File | Change |
|------|--------|
| `crates/server/src/error.rs` | add the ≥500 error log in `into_response()` (R1) |
| `deploy/cron/amem-consolidate-cron.sh` | preserve the error body + prune to 10 (R2, R3) |
| `specs/checks/14-cron-keeps-error-body.sh` | **new**: the stub-server check (500 keeps the body; 200 does not; prune to 10) |

**Not modified**: anything under `crates/core/` (the consolidation logic), the OPTS in the cron script, the
systemd units, the service's response bodies.

**Installing the changed script on the host (orchestrator, after review — not the worker):** copy
`deploy/cron/amem-consolidate-cron.sh` to `mvcorrea@lnx:~/.local/bin/` (the timer's copy), keeping the previous
version as `.bak-<ts>`, then confirm with `bash -n` **on the host** and diff the two copies. The next run is
05:00 UTC; the timer picks the script up without a reload.

## TDD Contract

| id | test | given | expects |
|----|------|-------|---------|
| R1 | `error_into_response_logs_server_errors_and_keeps_the_status` | an `ApiError` that maps to 500, captured with an in-process tracing subscriber | status is still 500 **and** exactly one error event was emitted containing the error text |
| R1 | `error_into_response_does_not_log_client_errors` | an `ApiError::BadRequest` | status 400, **zero** error events |
| R1-CONTROL | `error_into_response_body_is_unchanged` | any error | the JSON body equals the pre-change shape (`{"error": …}`) |
| R2 | `bash specs/checks/14-cron-keeps-error-body.sh` | a stub server returning 500 and a body | the body file exists under `$STATE_DIR`, the summary names it, exit 0 |
| R2-CONTROL | same script, case "stub returns 200" | a stub returning a valid report | **no** error body file is created, exit 0 |
| R3 | same script, case "15 failures" | 15 runs | exactly 10 bodies remain, the 5 oldest removed |

**R1 (the logging test) is the acceptance test.** The naive implementation writes `tracing::error!` *outside*
the function or on every response — the control case catches the second. Where you cannot install a capturing
subscriber without a new dependency, say so and use `tracing_subscriber` if it is already a dev-dependency;
**do not add a dependency** (N2) and **do not** substitute a grep for the behavioural test.

**Where to revert to falsify:** revert the `tracing::error!` line inside `into_response` (the site the test
exercises) and watch the logging test fail; revert the `mv` in the cron branch and watch the stub-500 case fail.

## Exit Criteria

- [ ] `cd /projects/amem && cargo xtask lint` — `verdict OK findings=0` [guard]
- [ ] `cd /projects/amem && cargo xtask fmt` — `verdict OK` [guard]
- [ ] `cd /projects/amem && cargo xtask test` — the suite, with the three new tests present and passing [guard]
- [ ] `cd /projects/amem && bash specs/checks/14-cron-keeps-error-body.sh` — all three cases pass (500 keeps the body; 200 does not; prune to 10)
- [ ] `cd /projects/amem && ! grep -q 'rm -f "$part"' deploy/cron/amem-consolidate-cron.sh` — no raw delete of the response file in the failure path (the body is preserved, not destroyed)
- [ ] `cd /projects/amem && grep -cF 'tracing::error!' crates/server/src/error.rs` — prints `1`: the ≥500 log lives in the single funnel `ApiError::into_response`
- [ ] `cd /projects/amem && cargo build --release --features entity-graph,llm --bin amem` — builds (N1: the feature set production uses still compiles) [guard]
- [ ] `! git -C /projects/amem diff --name-only | grep -qE '^crates/core/'` — core untouched (N1) [guard]

**Criterion repair (orchestrator, 2026-09-28).** The first `verify` run failed on criteria 5 and 6 — and both were
**defects in this spec, not in the implementation**. (5) was a bare `grep -c`, which exits 1 when the count is 0,
i.e. it failed exactly when the fix worked; (6) used `error!\(`, an invalid ERE that makes grep abort with
`Unmatched ( or \(`. Both are now negative/`-F` forms. Worth recording: the standard `check` gate (acceptance
criteria must fail pre-implementation) WOULD have flagged (5) as a SUSPECT — this spec predated that gate, which is
precisely the cost of dispatching before the standard runner existed.

**Criterion rules:** the **first backticked span is the command**; every criterion above was run against the
pre-implementation tree by the orchestrator and **fails there** (the logging test does not exist, the grep for
`rm -f "$part"` prints 1, the stub script does not exist). Do not put real logic inline — it lives in
`specs/checks/14-cron-keeps-error-body.sh`.

**Prose criteria:**

1. Paste the raw output of a **forced 500 on a copy** twice: once with the pre-change binary (no error line)
   and once with the changed binary (one error line naming the error text). If you cannot produce a 500
   deterministically, **STOP and report how far you got** — do not fake it.
2. Report the new tests' names and their raw pass lines, unsummed.

## Gate, frozen in advance

| what is measured | corpus | threshold | decided before the run? | if it FAILS |
|---|---|---|---|---|
| a real end-to-end failure leaves a body + a server log line | the 2026-09-27 20:23 backup, spare port, same OPTS as the cron | both present | YES (2026-09-27) | the change did not work — fix it, do not narrow the criterion |

## Guardrails

- **G1 — do NOT edit this spec.** If it is wrong, STOP and report.
- **G2 — do NOT commit.** Leave the work in the working tree.
- **G3 — do NOT weaken or delete a test**; no new `#[allow]`/`#[ignore]`; no public API removed.
- **G4 — do NOT write to the live store or restart the live service.** Every run uses a copy on a spare port.
- **G5 — do NOT change the consolidation OPTS**, and do not "fix" the 500 by disabling `synthesise`.
- **G6 — report raw output, never summed totals.**
- **G7 — report a wrong premise rather than coding around it.**

### Error handling expectations

The whole point: a failure must not be able to leave no trace. If the preserve step itself fails (disk full,
permission), it must print to stderr and still exit non-zero — never exit 0 having kept nothing.

## Rollback

Revert both files (`git checkout -- crates/server/src/error.rs deploy/cron/amem-consolidate-cron.sh`); on the
host restore `~/.local/bin/amem-consolidate-cron.sh.bak-<ts>`. No data was touched; preserved bodies can stay
(they are diagnostics) or be removed with `rm`.

---

## Appendix — the finding as filed (from `/projects/amem/docs/04-development/2026-09-27-amem-whole-codebase-review-and-improvement-report.md`)

> **F1 | Nightly consolidation has failed silently two nights in a row.** 2026-09-26 and 2026-09-27 each returned
> `HTTP 500` about 2 minutes into the run, with `synthesise:true`. The server does not log API errors, the cron
> script **deletes the error body**, the health checker writes "ERROR" to a file nobody reads, and the metrics
> series records `null`. The next run is 2026-09-28 05:00 UTC and will most likely fail again.

---

## REVIEW-EXTENSION — provenance, gate, and inherited rules

- **Owner of judgement**: the orchestrator (this file). **Executor**: sonnet (claude + sonnet, per this project's pipeline).
- **Labelling rule**: mark every premise **CONFIRMED** (read/ran) or **INFERRED** (reasoned).
- **Acceptance test + CONTROL**: required (see TDD Contract) — the control catches "logs on every response".
- **Falsify at the site the test reaches.**
- **Re-review**: when it lands, resume the Opus session `16274936-287a-4026-b676-77a409989daa` with
  `templates/re-review-brief.md` and map changes back to F1.
