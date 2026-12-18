# amem — spec-39: consolidation skips telemetry in the pair lanes, logs per-step time, and stops when dropped

#: depends=spec-35,spec-36 status=done block=-

- **Project**: `/projects/amem`
- **Authored**: 2026-12-18 from the production-readiness review (B1, findings 1.1/1.4/1.6) and the
  A2 measurement now running.

## Verified premises (2026-12-18)

- 49 consecutive nights without a `consolidate: done (audit)` line (last success 2026-10-30).
- The topic `workspace` holds 39,966 live items, 38,913 of them telemetry (`workspace/activity/*`). Steps 1
  (lexical merge), 1b (cosine merge) and 2 (conflict scan) run synchronously per topic over all pairs and
  only guard telemetry as *loser* (merge_lexical.rs:138, part05.rs:258) — telemetry pairs are still scanned
  and telemetry-vs-telemetry ambiguous pairs are queued for the LLM (part05.rs:279-282).
- **A2 measurement (in flight)**: a no-LLM consolidation (`disable_llm=true, synthesise=false`) on a copy
  of the 12-18 backup (`/var/tmp/a2-20261218/agent-memory.redb`, 43,965 items) started 2026-12-18T14:21:23Z
  and was still running at **41:34 elapsed** with the service at 100 % of one core and **no per-step log
  line**. So the LLM is not what fails the night; the synchronous pair lanes are (final elapsed recorded
  in QUEUE-MASTER when the pass ends).
- The deadline counts from enhancer construction (start of the pass); if Steps 0–1b exceed 1200 s the pass
  makes zero LLM calls and still overruns 1800 s. Validation spawns up to 150 tasks that only check the
  budget when spawned (`try_consume_call` in the spawn loop, validator_parts/part01.rs:376), so the deadline
  is never re-checked while they wait on the 4-slot semaphore (worst case ~9,000 s).
- `systemd TimeoutStartSec=1800` equals the job's own POST timeout, so systemd can kill the job before it
  writes its ERROR line.

## Requirements

- **R1 — telemetry is not a pair candidate.** In Step 1 (lexical), Step 1b (cosine) and Step 2 (conflict
  scan), an item whose key is telemetry (`crate::telemetry::is_telemetry_key`) is removed from the pair
  loop entirely (both sides), not just guarded as loser. The predicate has one home (`telemetry.rs`).
  Knowledge-vs-knowledge pairs are unchanged. Telemetry items are never archived/merged by these lanes;
  they remain live and retrievable via `include_telemetry=true`.
- **R2 — per-step timing is observable.** `consolidate()` logs one INFO line per step with elapsed seconds:
  `consolidate: step=<lint|lexical|cosine|conflict|validate|synthesis|decay|evict> elapsed_s=<f> ...`, and
  a final `consolidate: done total_elapsed_s=<f>` (both with `audit` marker as the existing done line).
  The report gains `step_elapsed_s: BTreeMap<String, f64>` and `total_elapsed_s: f64`; REST/MCP/JSON
  report mirrors it (parity test).
- **R3 — dropped client / error is logged, and the pass notices cancellation.** The spawned pass in
  `routes/consolidate.rs` logs `consolidate: client dropped at step=<...> elapsed_s=<f>` when the client
  disconnects (the handler future is dropped) and `consolidate: pass error: <e>` on any error; a
  cancellation flag is checked between topics/steps so a dropped or shut-down pass stops at the next
  boundary instead of running to completion.
- **R4 — budget accounting is not doubled.** A skipped LLM call because of budget/deadline increments ONLY
  `llm_budget_skipped` (or `llm_deadline_hit`), never `merge_synthesis_failed`/`declined`; the deadline is
  re-checked inside each validation task when it acquires its permit (a task that finds the deadline hit
  makes no call). `consolidate-health` parses `llm_budget_skipped`/`llm_deadline_hit` from the real job
  line format (`key=true`, not only u64) and prints both in its `ok:` line.
- **R5 — tests.**
  - Core: a store with 4 telemetry items (2 near-identical, 2 identical) + 2 knowledge items (1 near-dup):
    a pass with `disable_llm` and `synthesise=false` scans zero telemetry pairs — asserted through the
    report counters (`pair_lanes_skipped_telemetry: usize` new counter, `conflict_candidates` only from
    knowledge), neither telemetry item is archived/merged, the knowledge near-dup merge still happens
    (control).
  - Unit: `step_elapsed_s` contains the steps that ran and `total_elapsed_s >= max(step)`.
  - REST parity: the DTO mirrors `step_elapsed_s`, `total_elapsed_s`, `llm_budget_skipped`,
    `llm_deadline_hit` (existing mirror test extended).
  - consolidate-health: a test feeds `summary_fields(<real job summary JSON>)` through `parse_counters`
    and asserts both budget fields survive and appear in the `ok:` line; a near-miss `llm_deadline_hit=0`
    line parses as false, not absent.
  - Cancellation: a small test drops the pass future between steps (or sets the flag) and asserts it stops
    and logs `client dropped`.
- **R6 — systemd**: `deploy/systemd/user/amem-consolidate.service` `TimeoutStartSec=1900` (job POST timeout stays
  1800) so the job always writes its own ERROR/exit line before systemd intervenes.

## Exit criteria

- [ ] `cargo test -p agent-memory-core --features llm --test integration_consolidate_telemetry_lanes 2>&1 | grep -q 'test result: ok. 1 passed'`
- [ ] `cargo test -p agent-memory-server --lib consolidate_health 2>&1 | grep -q 'test result: ok.'`
- [ ] `cargo test -p agent-memory-server --lib routes::consolidate 2>&1 | grep -q 'test result: ok.'` and no FAILED
- [ ] `grep -q 'TimeoutStartSec=1900' deploy/systemd/user/amem-consolidate.service`
- [ ] copy pass finishes in < 600 s after the change: `curl -s -m 900 -X POST … /v1/memory/consolidate -d '{"disable_llm":true,"synthesise":false}'` on a fresh copy of the 12-18 backup, and the response contains `total_elapsed_s`
- [ ] `cargo xtask gate` rc 0

## Guardrails

- Never relax the no-loss gate or any threshold; telemetry stays stored, retrievable (with the flag),
  and visible to `/v1/health` / graph stats.
- Knowledge-vs-knowledge behaviour is unchanged (same thresholds, MAX_CANDIDATES, guards).
- Budget/deadline semantics unchanged: at most `llm_max_calls` calls, never past the deadline.

## Files to Modify

- `crates/core/src/consolidate_parts/{merge_lexical.rs,part05.rs,conflict_detection.rs,part01.rs,part03.rs,part08.rs}`,
  `crates/core/src/validator_parts/part01.rs`, `crates/core/src/routes`-facing report types,
  `crates/server/src/routes/consolidate.rs`, `crates/server/src/job/consolidate_health.rs`,
  `crates/server/src/job/consolidate.rs` (summary counters), `deploy/systemd/user/amem-consolidate.service`,
  `docs/ops/QUEUE-MASTER.md`, `HANDOFF.md`.

## Live verification 2026-12-18T15:31Z (deploy `0.1.0+2ca5adc`)

- **Before (A2, old binary)**: no-LLM pass on the 12-18 copy ran **> 66 min** (stopped at 01:06:44
  elapsed while still running, 100 % of one core) and never logged a step.
- **After (new binary)**: same copy (`/var/tmp/a2b-20261218`, sparse copy of `amem-20261218T053000Z`):
  HTTP 200, `total_elapsed_s=213.405` (3.6 min), `step_elapsed_s={lint:0.021, lexical:8.215,
  cosine:0.017, conflict:180.566, decay:20.921, evict:0.093}`, `pair_lanes_skipped_telemetry=119787`
  (= 3 lanes x 39,929 telemetry rows), `duplicates_merged=3`, `memories_archived=134`,
  `llm_calls_made=0`, `cancelled=false`. Journal shows one `consolidate: step=<x> elapsed_s=<f>`
  line per step and `consolidate: done total_elapsed_s=213.405`.
- Conflict scan over the 4,043 knowledge rows is still 180 s (O(n²) knowledge pairs); under the
  600 s criterion, noted for a later pass.
