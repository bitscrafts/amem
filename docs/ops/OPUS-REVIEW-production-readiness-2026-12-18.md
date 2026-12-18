<!-- Filed 2026-12-18T12:27:43Z from an Opus plan-mode analysis run.
     Produced by: Claude Code + claude-opus-5-5, plan mode, READ-ONLY (no project writes).
     Brief: /projects/_tmp/amem-prodready-review-20261218/brief-prodready.md
     Inventory the report was measured against: /projects/_tmp/amem-prodready-review-20261218/codebase-inventory.txt
     Repo HEAD at analysis time: c6f9cff (tree: 1 changed paths)
     Run: session 3ab4c602-b704-409a-9dba-1beb24ad91a0, stop_reason end_turn, turns 53, cost $4.0045906

     STATUS: NOT a spec and NOT a plan of record. Nothing in this document is authorised work.
     Every proposal needs its own pre-registered gate before implementation, and any idea previously
     closed by a measurement stays closed until a NEW measurement reopens it.

     Anything marked "asserted-from-memory" is NOT verified — treat it as a lead, not a fact. -->

# amem production-readiness verdict after the 2026-12-18 batch (specs 35–38)

*Analysis only: I wrote nothing to the repo, built nothing, and called no mutating endpoint. Evidence comes from the code at `c6f9cff`, host logs read over ssh, and read-only REST calls between about 12:05 and 12:20 UTC on 2026-12-18.*

## Contents

1. Part 1: Verdict
2. Part 2: Findings
   - 2.1 Q1: did specs 35–38 close their defects?
   - 2.2 Q3: the 4 GiB store and the backups (DEF-054b)
   - 2.3 Q4: risks in tonight's run
   - 2.4 Q5: the remaining gaps
   - 2.5 Q6: where the brief is wrong, and which measurements I distrust
   - 2.6 What not to do
3. Part 3: Tonight's check, the minimum acceptance checks, and the ordered next actions

---

# Part 1: Verdict

**amem is not production ready.** It serves reliably: health ok, search works, telemetry is excluded live, and the journal has no panics. But nightly maintenance has not completed once in **49 nights**. The last successful consolidation was on 2026-10-30 (`~/.local/state/amem/consolidate-health.log`: `2026-10-30T07:00:01Z ok: validated=392 llm_calls=423`). Every night from 2026-10-31 to 2026-12-18 is an `ERROR` line.

The checks did go red every morning. Nobody was told.

Specs 35–38 are real code, but they do not fix the main problem behind the nightly failure. One of them (spec-36) will make tonight's no-loss gate fail by construction.

| Operator point | Status | Evidence |
|---|---|---|
| **1. Nightly maintenance** | **OPEN** | Spec-35 limits LLM calls. The pass's synchronous O(n²) pair scans over topic `workspace` (39,966 live items, 38,913 of them telemetry) have no limit. On 12-18 the pass was still archiving at 06:05:27, 65 minutes after it started and 35 minutes after the job gave up. It never logged `consolidate: done (audit)`. |
| **2. Retrieval quality** | **FIXED-UNPROVEN** | Telemetry exclusion works live: hook log lines after the 11:34 deploy show `tel_slots=0`. Knowledge reachability on the new code (`knowledge_rate`, 0.712 yesterday) has not been measured yet. Test probe items (`workspace/probe/teste-*`) appeared in 2 of the 5 injections logged since 12-17. |
| **3. Observability / truthfulness** | **OPEN** | (a) 49 red mornings produced no alert. (b) `/v1/health` says `status: ok` with maintenance broken for 7 weeks. (c) `metrics-append` passes every day but writes the same frozen Oct-30 baseline (`health_llm_calls=423`) and `sum_*=null`. (d) Spec-35's `llm_deadline_hit` never reaches `consolidate-health` (finding 1.2). (e) When the client times out, the pass's outcome is not logged anywhere. |
| **4. Disk** | **OPEN** (not an emergency tonight) | `/podman` is at 94 % with 42 GB free. The live file is sparse: 4.29 GB apparent, **2.3 GB allocated**. Backups write it out at full size (4.1 GB each). At the current retention, that leaves about 14 GB free by about 12-25 and fills the volume by mid-January. Backups are hot file copies of a database being written to, and they sit in the same volume group as the live data. |

### Blockers, ranked

| # | Blocker | Severity | Confidence | What closes it |
|---|---|---|---|---|
| B1 | The consolidation pass can't finish in 1800 s: three O(n²) pair lanes run over a 39,966-item topic, ~97 % of it telemetry. Nothing bounds them, and there is no await point until Step 2. | blocker | medium-high | Pair lanes skip telemetry. The pass logs per-step elapsed time. On a copy of the 12-18 store, with no LLM, the pass finishes in under 600 s. Then 3 nights in a row with exit 0 and duration ≤ 900 s. |
| B2 | The no-loss gate will fail tonight on its **global** rate. Its probe calls `retrieve_semantic`, which now drops telemetry, while 38.9k telemetry items stay in the population. | blocker | **high** | A new spec: each population is probed through the live path that serves it, with threshold 0.17 and populations unchanged. Or leave it red and record the defect. A gate that stays red forever is what got ignored for 49 nights. |
| B3 | A red check never reaches a human. | blocker | high | A systemd `OnFailure=` hook, plus a `maintenance` block in `/v1/health` (`degraded` when the last good consolidation is more than 36 h old). Must be falsified with a planted failure. |
| B4 | Backups: hot copies of the live file, written out at full size, no free-space guard, nothing off-device. | major | high | Sparse-aware or consistent snapshot copy, a guard that refuses to run when free space is below 3× the store, and restore verification of every table. |
| B5 | Store growth of 0.54 GB to 4 GiB is unexplained, and there is no way to reclaim space (DEF-054b). | major | medium | One measurement: per-table redb stats on copies of the 12-17 and 12-18 backups. Then the rebuild-and-swap described in 2.2. |
| B6 | The outcome of a timed-out pass is invisible: no done or abandoned log, and `ApiError` is not logged. Shutdown waits on a running pass until systemd sends SIGKILL (12-17 05:01:51). | major | high | Log a line when the pass is dropped or errors. Add a cancellation token honoured between steps and between topics. |

---

# Part 2: Findings

## 2.1 Q1: did specs 35–38 close their defects?

### Spec-35 (`0da2804`): real code, wrong main cause, one surface that only looks done

**1.1 Main finding: the budget doesn't bound what actually ran long.**
- The order in `consolidate()` is:
  - Step 0: lint.
  - Step 1: lexical merge, all pairs per topic (`merge_lexical.rs:21-62`).
  - Step 1b: cosine merge, all pairs per topic (`part05.rs:159-185`).
  - Step 2: conflict scan, then LLM validation (`part05.rs:308-317`).
- Steps 0 to 1b run synchronously. Between the corpus load (`part05.rs:30-31`) and line 315 there is no `.await`, only `block_in_place`.
- Topic `workspace` holds **39,966 live items**; 38,913 have `workspace/activity/` keys (catalog query, 12:15 UTC). That gives about **799 M pairs per lane**. The lexical lane does 4 hash lookups and 2 hash-set walks per pair, which is microseconds each, so roughly 20–40 minutes for that lane alone.
- The telemetry guard only stops telemetry from being the *loser* of a merge (`merge_lexical.rs:138`, `part05.rs:258`). Telemetry pairs are still scanned every night. Ambiguous cosine pairs are queued for the LLM without any telemetry filter (`part05.rs:279-282`).
- Journal evidence for 12-18:
  - Request at 05:00:02.
  - C77 archive WARNs at 06:05:20 and 06:05:27. Archiving comes from the Step 1b path (`part05.rs:262`) or later.
  - No `consolidate: done (audit)` line (`routes/consolidate.rs:247`) before the 10:56 deploy.
  - The 10:56 stop took 1 s. On 12-17 a stop during a running pass needed SIGKILL after 90 s, so by 10:56 the pass had already ended without logging anything.
- My reading: the future was dropped at the first `.await` after the client disconnected, or it errored silently (`ApiError` has no tracing). Either way the pass was still in synchronous code at least 35 minutes after the client left.
- The Oct-30 report shows `conflict_candidates_overflow=15,648,661`, so pair counts were already huge when the store was smaller.
- **The deadline counts from when the enhancer is built** (`validator_parts/part01.rs:327`), which is the start of the pass. If Steps 0–1b take more than 1200 s, tonight's pass makes zero LLM calls and still overruns 1800 s.
- **Confidence: medium-high.** What would settle it: time a no-LLM pass on a copy of the 12-18 store (action A2 in Part 3).

**1.2 Appearance-only: `llm_deadline_hit` never reaches consolidate-health.**
- The job writes the JSON bool as `llm_deadline_hit=true` (`job/consolidate.rs:173-178`, `format!("{k}={v}")`).
- `parse_counters` keeps only values that parse as u64 (`consolidate_health.rs:45-55`), so the field is silently dropped.
- The test feeds `llm_deadline_hit=1`, an input the live job never produces. This is exactly the "re-enactment input" pattern the constraints forbid.
- The `ok:` line (`consolidate_health.rs:234`) prints neither budget counter, so R5's claim that they are "visible, counted" holds only in the raw summary log.
- Severity minor, confidence high. The test that would catch it: feed `summary_fields(<real REST JSON>)` into `parse_counters`.

**1.3 A budget skip is miscounted as a failure.**
- A refused `synthesise_merge` returns `None`. `part03.rs:148-154` then counts it as `merge_synthesis_failed += 1`.
- A refused cluster synthesis returns `Declined`. `part08.rs:71` counts it as `declined` and logs a WARN, "synthesis attempt produced nothing".
- Each skip is therefore counted twice (as skipped and as failed or declined), and it can push the `merge_synth_failed > validated` alert (`consolidate_health.rs:85-92`).
- Severity minor, confidence high.

**1.4 The deadline does nothing inside validation.**
- `try_consume_call` runs in the loop that spawns tasks (`validator_parts/part01.rs:376`). Up to 150 tasks are spawned at t≈0 and then wait on the 4-slot semaphore, so the deadline is never checked again during validation.
- Worst case at `timeout_secs=60` with 3 retries: 150/4 × 4 × 60 s ≈ 9,000 s.
- The budget limits the *number* of calls but not their *duration*. Today's typical latency makes this harmless; a slow provider would not be.
- Severity minor, confidence high.

**1.5 What did work:**
- The counting is correct at all three call sites (`:376`, `:422`, `:444`). Calls are counted when started, not when a permit is acquired, which is an improvement.
- Defaults merge without overriding explicit values.
- The parity sentinels pass through REST and MCP.
- The TCP-mock test does count real HTTP requests.

**1.6 Unchanged and still risky:**
- The systemd `TimeoutStartSec=1800` on `amem-consolidate.service` equals the job's own POST timeout (`job/consolidate.rs:366`).
- When systemd wins the race, the job dies before writing its ERROR line. That explains the 7+ "no consolidation summary" mornings (11-10, 11-14, 11-18, 11-22, 11-29, 12-09, 12-10, 12-13, 12-15).

### Spec-36 (`b14b503`, `e89f09a`): correct for the hook, breaks the no-loss gate

- **1.7** The exclusion sits before scoring, inside `retrieve_semantic_with`. Over-fetch is `k*10, min 50` (`part04.rs:42`). `search_with_type_with` covers both the no-filter and type-filter branches. MCP and REST go through the trait default, which is false. `retrieve_for_topic`, `retrieve_by_tag` and `get_item` are unchanged, as intended.
- **1.8 Blocker, high confidence: the no-loss gate probes a store copy with `mem.retrieve_semantic(None, &query, k)`** (`no_loss_gate.rs:388`). That now excludes telemetry, while the population still contains all 38.9k telemetry items.
  - A probe counts as a sibling when a returned key shares its `key_family` (`eval_parts/part01.rs` `key_family`). Yesterday 22,413 of the "reachable" probes were siblings, mostly telemetry rows returning other ledger rows from the same day.
  - Tonight every telemetry probe is Unreachable by construction. Predicted **global `unreachable_rate` ≈ 0.89–0.95**, failing alongside whatever `knowledge_rate` turns out to be.
  - The HANDOFF predicts only a `knowledge_rate` change.
  - Corollary: yesterday's 0.068 global rate was mostly telemetry finding telemetry. It said little about knowledge.
- **1.9 Residual risk:** with 90.6 % of the corpus being telemetry, a 50-candidate lane can come back with fewer than k knowledge hits on vague queries. That's acceptable at k=3 and not a defect.

### Spec-37 (`764407b`): honest, but "coverage" is not NEED-003's freshness

- **1.10** The numerator now counts only covered keys that are live knowledge keys, so the ratio stays ≤ 1. The new summary format still starts with ` rate=`, so `metrics_append.rs:178` reads the global rate correctly. `knowledge_rate` is never written to `metrics.jsonl`.
- **1.11** Coverage means "linked to at least one entity". An item that was extracted with 0 entities counts as uncovered. An item edited after extraction counts as covered but stale. So 27.8 % is entity-linked share, not extraction freshness. That is why it disagrees with Opus's 2.7 %. It is still a denominator decision for the operator (DEF-004).

### Spec-38 (`f1a56b3`): the observability parts are honest; the compact endpoint is a footgun

- **1.12** `redb_bytes` reports the file's *apparent* length. The live file is sparse (`du` 2.3 G against 4.1 G apparent), so `redb_bytes_per_item=100 KB` overstates real use roughly 2× and says nothing about live data versus free pages.
- **1.13** `compact_file` (`redb_store_parts/part05.rs:73`):
  - uses `.expect(...)`, a panic path in production code;
  - holds the handle's write lock for the whole of `db.compact()`, which on a 4 GiB file is minutes of a stalled service;
  - has a comment saying 4.7 → 6.4 MB while the spec and test say 8.9 MB.
- The 503/busy path is honest, because `try_unwrap` fails while readers exist. But a route documented as "do not run" should not be reachable with just the bearer token. Guard it behind a config flag that defaults to off.

## 2.2 Q3: the 4 GiB store and the backups (DEF-054b)

**What I measured (read-only, on the host):**
- The redb file was **exactly 539,504,640 B in all six generations from 12-12 to 12-17**, then **4,295,503,872 B on 12-18**. That is 4 GiB plus 131 pages: redb's first region filled to its maximum, which is allocator growth in doublings, not a slow build-up.
- The live file has 2.3 GB of allocated blocks against 4.1 GB apparent.
- `GET /v1/graph/stats` now reports **159,548 entities and 483,700 relations**. The HANDOFF says 13,347 and 27,554.
- `pi-improved` has 3,644 files in the code graph.

**Candidate causes, best first:**

| Cause | Evidence for | Evidence against | What would confirm it |
|---|---|---|---|
| **Code-graph indexing on 12-18, about 02:43–03:28** (DEF-050, pi-improved; about 36 batched POSTs; `apply_code_graph_delta` writes ENTITY, ENTITY_BY_ITEM, RELATION, RELATION_BY_ENTITY ×2 and CODE_FILES, `redb_store_parts/part07.rs:43-118`; `replace_mentions` rewrites every mention edge in one transaction) | It is the one new thing on 12-18. About 146k entities and 456k relations were added. | — | Per-table `TableStats` on the two backup copies |
| Consolidation pass rewriting or archiving (C77 `ARCHIVE_VERSIONS`) | Ran on the same night | The same hung pass ran on every night from 12-12 to 12-17 and left the file at exactly 539.5 MB; about 1.2k archived items is around 12 MB | `ARCHIVE`/`ARCHIVE_VERSIONS` stats |
| Telemetry growth | Steady inflow | +350 items a day can't add 1.7 GB | ITEMS stats |
| Restart churn (4 restarts on 12-18) | — | Startup reads vectors and writes nothing large | — |

**Leading cause:** the code graph, at medium confidence. **The one measurement:** copy both backup `.redb` files into a `mktemp -d` directory. Open each with a small read-only stats tool and print `begin_write()?.stats()` (allocated, leaf, branch and fragmented bytes) plus `len()` and stored bytes for every table in `list_tables()` and `list_multimap_tables()`. Never open the live file this way.

**Reclaim path (a rebuild into a fresh file):**
1. A binary subcommand `amem store rebuild --src <file> --dst <new>`. It refuses to run if the source is locked, so it can only run while the service is stopped, and redb's own file lock enforces that.
2. It enumerates tables with `list_tables` / `list_multimap_tables`, not from `schema.rs`, so no table can be silently left out.
3. It copies each table in key order, in batches of about 10k rows per transaction.
4. **Pre-registered gate:**
   - the destination has the same set of tables;
   - each table has the same row count;
   - each table has the same sha256 over its ordered `k‖v` stream;
   - after the swap, REST `live_items`, `graph/stats` entities and relations, and the code file counts all match their pre-stop values;
   - `amem job canary` passes.

   I make no claim about how much it will shrink until the stats measurement shows the live bytes.
5. Swap:
   1. take a fresh `backup --verify`;
   2. stop the service;
   3. run the rebuild;
   4. `mv` the old file to `agent-memory.redb.pre-rebuild-<ts>` (kept, never deleted);
   5. `mv` the new file into place;
   6. start the service.

   Expected downtime is a few minutes. The hooks have to fail open during it, and ledger writes in that window are lost.
6. Rollback: stop, `mv` the old file back, start.
7. Better long-term: run the same export code inside the service, under a read transaction. That gives a consistent, compact, online backup and supplies the input for the rebuild.

**Backups before tonight's 05:30 run:**
- Tonight adds about 4.3 GB and prunes the oldest daily (12-12, 0.36 GB), leaving about 38 GB free. That is safe for tonight.
- By about 12-25 (7 daily copies at 4.3 GB, plus a 4.3 GB weekly on Sunday 12-20) about **14 GB** is left on a volume shared with `/projects` and podman. Steady state is 11 × 4.3 ≈ 47 GB, more than what is free.
- If the store ever grows into a second region, each generation is about 8.6 GB and the volume fills in under a week.
- Choices for you to make this week, none of them deletions:
  - lower `AMEM_BACKUP_KEEP_DAILY` / `_KEEP_WEEKLY` in the unit's environment (a retention policy, not a check);
  - `mv` the September `pre-move`, `pre-native` and `quiescent` copies (3.9 GB) to `/` (80 GB free);
  - then land sparse-aware copying and a free-space guard in code.
- Also: `std::fs::copy` of a file that is being written (`backup.rs:275-277`) is not a consistent snapshot. Tonight it may overlap with a consolidation pass that is still running.

## 2.3 Q4: risks in tonight's run

- **The budget is mostly beside the point.**
  - If Steps 0–1b run past 1200 s, the LLM makes zero calls (deadline hit) and the pass still overruns.
  - If the pass does reach Step 2, the up-to-400 candidates (`conflict.rs:179` `MAX_CANDIDATES=200` per lane) are probably mostly telemetry pairs. The 150 calls would go to validating telemetry against telemetry, which is useless work.
  - Pre-existing synthesis caps already bound clustering (10 calls, 600 s; `synthesis_parts/part01.rs:26-29`).
- **The no-loss gate measures something different now.** The global population is mostly probed through a path that can't return those items. The knowledge-only population is probed on the hook's path, so `knowledge_rate` is the one meaningful number tonight.
- **Ordering traps:**
  1. A pass that times out keeps running inside the service and overlaps the 05:30 hot copy and the 05:45 probe (CPU contention on 32 cores; one consolidation thread).
  2. If the pass does succeed, consolidate-health compares against the **Oct-30 baseline** (`lint=1078`, `plans_held=9`). An alert for `lint_issues` or `plans_held` "> 3x baseline" is plausible and would be an artefact of the 7-week gap.
  3. Each partial pass re-runs the same O(n²) work from scratch. Nothing carries over.

## 2.4 Q5: the remaining gaps

| Item | Blocks production ready? | Cheapest closure | More urgent than disk? |
|---|---|---|---|
| DEF-004/NEED-003: drain of ~2,900 items | No (documented limitation). Draining now would also add entity rows to a store whose growth is unexplained. | You choose the denominator; drain after B1 and B5. | No |
| DEF-030/036 flakes | No (gate reliability, minor) | Reproduce with 50 loops under load; serialise the tests without touching the assertions | No |
| DEF-048 hook latency (707–1543 ms live today against 237–286 ms synthetic) | No (should fix) | Per-stage `curl -w` timings in the hook log | No |
| OPS-028/029 papers | No | — | No |
| Low-priority rows | No | — | No |
| **New:** alerting (B3), `metrics-append` frozen values, probe items in production, backup consistency, systemd timeout race | B3 yes; the rest should fix soon | See Part 3 | B3 yes |

## 2.5 Q6: where the brief is wrong, and which measurements I distrust

**Corrections:**
1. "First full unattended night" is wrong. The timers have run unattended for months, and consolidation has failed **49 nights in a row** (last success 2026-10-30).
2. The 12-17 generation was 539.5 MB apparent (430 M is its `du`). The 12-18 live file is sparse: 2.3 GB allocated. "100 KB/item" is an artefact of the sparse file.
3. Blaming the hung pass for the growth (the premises of specs 35 and 38) is unsupported, because the identical hung passes on 12-12 to 12-17 left the size unchanged. The graph grew 12× in entities overnight.
4. "Then nothing until the POST timeout": the service kept running the pass until at least 06:05:27 and ended it without any log line.
5. "Threshold and populations unchanged" is true, but spec-36 changed what the probe can return, so the global rate goes red.
6. `deploy/hermes/` holds only `agent-memory-pre.sh`. The live hooks are `gate.sh`, `ledger.sh`, `mcp.py` and `pre.sh`; there is no `write.sh`.
7. pi-improved has 3,644 files (not 3,575). The HANDOFF headline numbers are stale: coverage 35.7 %, 13,347 entities.
8. Spec-35 R5: "visible, counted" is false for `llm_deadline_hit` (finding 1.2).

**Measurements I distrust:**

| Measurement | Why | How to re-take it |
|---|---|---|
| "restore verified 43965/43965" | It counts ITEMS only, from a hot copy. Graph, code and vector tables are never checked. | Compare every table's count and digest |
| Global `unreachable_rate` of 0.068 | Mostly telemetry finding telemetry | Report each population on its own path |
| Hook latency of 237–286 ms | Synthetic | Use live p50 and p90 from `amem-access.log` (live since 12-17: p50 1,712 ms over 61 lines, mostly before the fix) |
| Gate #146 | Exercises the enhancer, not how long a real pass takes | — |
| The redb compact result | A 4.7 MB toy store says nothing about 4 GiB behaviour. Its conclusion stands anyway because of the write lock. | — |

**What I'd require before calling it production ready:** the ten-minute checks in Part 3, all green, on 3 consecutive nights.

## 2.6 What not to do

- Don't run `/v1/store/compact` or `amem job compact`.
- Don't raise the job's POST timeout.
- Don't edit the gate's threshold or population to turn tonight green.
- Don't start the entity-graph drain or re-index pi-improved before B5 is measured.
- Don't delete any backup generation; use `mv` if space is needed.
- Don't read one green night as proof.

---

# Part 3: Tonight's check, the minimum acceptance checks, and the next actions

## 3.1 Tonight (2026-12-19), with predictions written down in advance

Tonight should be treated as a **diagnostic run**. It cannot be fully green: B2 is certain and B1 is likely.

| Time (UTC) | Job | Prediction | If it does the other thing |
|---|---|---|---|
| 05:00 | consolidate | P≈0.7: HTTP 000 at about 05:30 again; no `done (audit)` line | Exit 0: read `llm_calls` (≤150), `llm_budget_skipped`, `llm_deadline_hit`. A deadline hit with `llm_calls=0` means Steps 0–1b took over 1200 s, which confirms B1. A second 30-minute timeout means B1 is the binding constraint, not the LLM. |
| 05:30 | backup --verify | PASS; generation about 4.3 GB; free space about 38 GB | FAIL: check whether a still-running pass overlapped the copy |
| 05:45 | no-loss-gate | **REGRESSION; global rate ≈ 0.89–0.95** | Global ≤ 0.17 would mean my reading of `no_loss_gate.rs:388` is wrong, so investigate. The informative number is `knowledge_rate`: below 0.17 means spec-36 fixed reachability; above means a real retrieval defect remains. |
| 07:00 | consolidate-health | ERROR, exit 2 (cascade) | If the pass succeeded: an alert on `lint_issues` or `plans_held` against the Oct-30 baseline is plausible and is a stale-baseline artefact |
| 08:05 | metrics-append | PASS, with frozen `health_*` values | — |

Commands:
- `tail -3 ~/.local/state/amem/{consolidation-summary,consolidate-health,no-loss-gate-summary}.log`
- `journalctl --user -u amem --since '05:00' | grep -E 'consolidate:|C77|WARN'`
- `amem job backup --list`
- `df -h /podman`

## 3.2 Minimum acceptance checks (under 10 minutes, any fresh session)

1. `curl /v1/health`: `status: ok`, the expected `build_id`, and a new `maintenance.last_consolidate_ok` less than 36 h old (B3).
2. `consolidation-summary.log`, last line: counters present, exit 0, logged `elapsed_s ≤ 900`.
3. `no-loss-gate-summary.log`: `ok` with both rates ≤ 0.17, on the population definition registered by the new spec.
4. `consolidate-health.log`: `ok:` with the budget counters printed.
5. `amem job backup --list`: newest generation present; restore verification matched every table; generation size ≤ 1.1 × allocated bytes.
6. `df /podman`: projected 14-day free space ≥ 20 %.
7. A planted failing unit run (falsification) turns health `degraded` and fires the notification.
8. All of the above on 3 consecutive nights.

## 3.3 Ordered next actions

Ranked by impact on production readiness divided by cost and risk:

| # | What | Why | Gate | Cost | Rollback |
|---|---|---|---|---|---|
| A1 | Write tonight's predictions (3.1) into QUEUE-MASTER; set `TimeoutStartSec=1900` on `amem-consolidate.service` | So tonight's red is expected and explained; so the job always writes its own failure line | Tomorrow's lines match the table | 0 | Revert the unit |
| **A2** | **Spec-39:** pair lanes and the conflict scan skip `workspace/activity/*`; log `elapsed_s` per step; log when the pass is dropped or errors; cancellation token checked between topics. **First step, before any code change:** time a no-LLM pass (`disable_llm`, `synthesise=false`) on a `mktemp` copy of the 12-18 backup | B1: 49 nights red | Measurement first. If the copy pass takes under 10 minutes, my hypothesis is wrong. Then: the copy pass finishes in < 600 s after the change, and the night finishes exit 0 in ≤ 900 s. | No LLM; about 1 h CPU | Revert the binary |
| A3 | Spec-40: no-loss gate probes knowledge on the default path and telemetry with `include_telemetry=true`, with near-miss controls; threshold and populations unchanged | B2 | Pre-registered, on tonight's store copy | 0 | Revert |
| A4 | Alerting: `OnFailure=` plus a health `maintenance` block; `metrics-append` records baseline age | B3 | Falsified with a planted failure | 0 | Revert |
| A5 | Your retention choice plus `mv` of the September copies; then sparse-aware copy, free-space guard, and verification of every table | B4 | 3.2 #5 and #6 | 0 | Unit env |
| A6 | DEF-054b: the stats measurement (2.2); then you decide on the pi-improved code graph; then rebuild and swap with the pre-registered gate | B5 | 2.2 gate | 0 | `mv` the old file back |
| A7 | Should fix: budget-skip counting (1.2, 1.3), compact route behind a config flag with no `expect`, probe-item cleanup (your call), DEF-048 attribution, an off-device backup copy | — | — | — | — |

**Single next action: A2's first step.** Time a no-LLM consolidation pass on a `mktemp` copy of `amem-20261218T053000Z/agent-memory.redb`. It costs no LLM spend, about an hour of CPU, and touches nothing in production. If it runs well over 1800 s, I'm right that spec-35 can't make the night green, and spec-39 is the fix. If it finishes in under 10 minutes, I'm wrong, the LLM really is the bottleneck, and the next step is per-call latency instrumentation. Either way it settles the question that 49 failed nights left open.

None of this authorises work: you set priorities, spends and any deletion.