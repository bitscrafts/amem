# Session record — the whole-codebase review, its specs, and the spec-runner standard (2026-09-27/28)

**Scope**: one continuous session. It produced (a) a frontier review of the entire repository, (b) a set of
specs derived from that review, (c) three implementations through a newly standardised runner, (d) a re-review
of the first implementation, and (e) four new skills/tooling improvements. This document is the record; the
SSOT for each individual fact is linked, not copied.

**Status at the time of writing**: the review is filed; specs 14 and 16 are landed and verified; spec-15 is
verifying; spec-19 is gated and queued; specs 17 and 18 are scaffolds awaiting a decision. Production serves
`0.1.0+deb7dd4` with the entity-graph lane enabled and the corrected consolidation cron installed.

---

## 1. What was asked (the user's own words, in order)

| # | directive | how it was answered |
|---|---|---|
| 1 | *"lets use claude and opus to analyse the codebase, review the full documentation and look for ways on improvement, refinement and optimizations, topics like graph rag, data synthesis, consolidation, as the amem solution should appear as an everyday way to improve our conversations"* | §2 — the review |
| 2 | *"make it build a detailed report"* | §2 — the report (12,717 words, three parts) |
| 3 | *"every detail on the codebase is needed"* | §2 — the coverage contract (a row per file, plus a NOT COVERED table) |
| 4 | *"we need to see amem working to improve our everyday life!"* | §2 part 3 — the everyday-life proof; and §8's measured cold start |
| 5 | *"it is nice to have a skill to ask opus for a review on a topic/project! with helping scripts and templates!"* | §11 — the `opus-review` skill |
| 6 | *"add insights of amem to the skill!"* | §11 — resume-first, the review→implement→re-review pipeline, "everything lives in amem" |
| 7 | *"also a way to create insightful specs from it!"* | §11 — step 2 of the skill, `specs-from-report.sh` |
| 8 | *"detailed enough to any agent be able to implement it!"* | §4 — the spec format is `spec-author`'s, with an implementation-ready contract |
| 9 | *"check specs on existing projects for ideas!"* | §4 — CONFIRMED/INFERRED labels, `Owner of judgement`/`Executor`, the control case, `specs/checks/` |
| 10 | *"use our newly created skill to create the specs, then drop them to claude and sonnet to implement it!"* | §4, §5 |
| 11 | *"also one thing to think is about the spec author skill as it should create a shell script to run it from!"* | §6 — the runner |
| 12 | *"lets standardize the spec running phase"* | §6 — six phases, gates, per-spec evidence |
| 13 | *"with everything contained like the agent the model used in running the spec in a single script as we were doing 'claude+sonnet', 'pi+glm-5.3-flash', paths, api keys and so on"* | §6 — one self-contained script, lanes as variables |
| 14 | *"i am seeing chinese chars on the terminal"* | §7 — root-caused to the model's own output, not the terminal |
| 15 | *"thats the way we are actually running it, isnt it?"* | §6 — honest answer: not yet, the first dispatch predated the standard |
| 16 | *"dont forget to improve our skills"* / *"document everything!"* | §11, and this document |

---

## 2. The review

**Deliverable**: [`04-development/2026-09-27-amem-whole-codebase-review-and-improvement-report.md`](../04-development/2026-09-27-amem-whole-codebase-review-and-improvement-report.md)
(12,717 words; provenance header; three parts: dossier → findings/proposals → everyday-life proof).

**How it was produced**: Claude Code + Opus 5.5, `--permission-mode plan` (read-only — the model could not write
to the repo), effort high, 51 turns, **$10.30**, spawned three read-only Sonar explorers. The brief is kept at
`/projects/_tmp/amem-research/brief-opus-improvement-report.md`; the inventory it was measured against at
`/projects/_tmp/amem-research/codebase-inventory.txt`. The full text is also in amem under
`amem/review/whole-codebase-2026-09-27/*` (manifest + chunked parts, verified retrievable).

**Coverage**: core 32 files / 19,253 LOC · server 22 / 4,257 · mcp 3 / 1,328 · xtask 4 / ~1,750, plus tests,
examples, deploy surface, docs and specs — with a per-file coverage table and an explicit NOT COVERED table.

**The finding that mattered most**: the store is sound; **what is broken is the path between the store and the
model.** Findings, with their state today:

| id | finding | state |
|----|---------|-------|
| **F1** | nightly consolidation failed twice (HTTP 500) with **no server-side record** — the error path logged nothing and the caller deleted the response body | **half-closed**: spec-14 landed and is installed; the alerting half is spec-19; the body read is scheduled 05:10 UTC |
| **F2** | the injected block carries **140-char headlines** while the graph block was ~70% of it | spec-15 (verifying) |
| **F3** | automatic recall reaches only **41%** of the store (the hook always queries topic `workspace`, 503 of 1,224 items) | spec-18 (scaffold — needs the topic-scope decision) |
| **F4** | Hermes' own hooks flood the store with bookkeeping (95 of 98 merged keys on 09-25 were activity records) | spec-18 |
| **F5** | G5 does not describe production, and the judge shows a **second-slot bias** (10 of 13 decisive calls to slot B) | spec-17 (scaffold — a measurement, not code) |
| **F6** | the repo could not reproduce production: a routine deploy would have silently **removed the entity-graph lane** | **spec-16 landed** (`18598c0`) |
| **F7** | the retention signal is degenerate: `read` (1.0) is never recorded, `surfaced` (0.2) is self-generated by the hook's own top-3, `importance` never enters ranking (467/503 items ≥ 0.8) | open — the review's own proposal list |
| **F8** | knowledge-loss paths still open: C77 (archive body overwrite, fired 3× in the live journal), C75 (archived items stay in the BM25 index, ~956 ghost docs) | open |
| **F9–F12** | consolidation is built but effectively disabled (`evict_archived` defaults false while the nightly does not set it — the "an opt-in flag with no enablement story certifies dead code" pattern); other refinements | partially in specs |

**The ten premises the review corrected in the author's own brief** — the most instructive part of the exercise,
and the reason the skill now demands that section explicitly:

| premise as written | reality |
|---|---|
| the hook costs ~0.09 s per call | **~1000 ms** (measured); the 0.09 s figure was a single favourable sample |
| the session-end hook records the session | it writes only a **heartbeat** |
| `condense.rs` / `synthesis.rs` were "not built" (a 4-day-old inventory said 0 refs) | both exist (543 / 897 LOC) with integration tests — **the inventory was stale, the tree was the truth** |
| the graph lane's −6.0 loss showed the graph misleading the model | one of two −6.0 losses is CLEAN; the other is **item truncation**, and the judge rewards confident answers |
| latency numbers, item counts, several file:line anchors | corrected with `file:line` and commands |

---

## 3. The specs

Derived by `opus-review`'s step 2 (`scripts/specs-from-report.sh`), authored in `spec-author`'s format (six
sections, an acceptance test **plus its control**, exit criteria that must fail pre-implementation, guardrails).

| spec | purpose | state | evidence |
|------|---------|-------|----------|
| `14-cron-consolidation-failures-must-be-visible.md` | log every ≥500 in the single error funnel; preserve the failed response body instead of deleting it | **DONE** — verified 8/8, committed `5764334`, **installed on host** | see §5 |
| `15-injected-block-carries-memories-not-headlines.md` | 600-char items, graph capped at 25% of the budget, no injection on housekeeping turns (with the near-miss control) | **DONE** — verified 8/8, committed `f7b977c` | §4.5 |
| `16-repo-must-reproduce-production.md` | the deploy must build the features production runs; the unit must carry the flag; the stale claims fixed | **DONE** — verified 7/7, committed `18598c0` | §5 |
| `17-rejudge-g5-in-both-orders-before-deciding-the-graph-lane.md` | re-judge the 40 G5 materials in **both** orders to measure the judge's slot bias before any product decision | scaffold — it is a measurement, not code | — |
| `18-recall-pool-topic-scope-and-bookkeeping-hygiene.md` | the 41% visibility problem and the bookkeeping crowding the top-3 | scaffold — needs the topic-scope decision | — |
| `19-status-must-not-call-a-failed-night-ok.md` | F1's alerting half: report FAILED with the code when the last summary line is an error; name the newest preserved body; make `STATE`/`DATA` env-overridable so the check is hermetic | **DONE** — verified 6/6, committed `19bc865`, installed, proven in a real run | §4.6 |

Check scripts: `specs/checks/14-cron-keeps-error-body.sh` (stub server: 500 keeps the body, 200 does not, prune
keeps 10), `specs/checks/15-hook-injection-shape.sh` + `15-payload.json` (orchestrator-owned fixture),
`specs/checks/16-deploy-reproduces-production.sh` (asserts the deploy path yields a lane-enabled binary).

---

## 4. What landed

### 4.1 spec-14 — the diagnostic is no longer destroyed (`5764334`)

- `crates/server/src/error.rs`: a status-gated `tracing::error!` inside `ApiError::into_response` (the single
  place every route's error funnels through), **plus a capturing-subscriber test and a control asserting that
  4xx logs nothing**.
- `deploy/cron/amem-consolidate-cron.sh`: on non-200 the response body is `mv`d to
  `$STATE_DIR/consolidate-error-<UTC ts>-<pid>.body` (chmod 600), its path logged, and the set pruned to the
  last 10. Verified by a stub-server behaviour check.
- **Installed on host before the 05:00 UTC run**, and the install began with a **drift check**: the repo blob at
  HEAD and the host's installed copy were both `6d54c625dcd11ee3`, proving the change applies to exactly the
  code that was failing. Upload checksum `df899405a56a7da3` verified end to end; `bash -n` clean on the host;
  backup kept as `amem-consolidate-cron.sh.bak-20260928T030040Z`.
- **Not in effect**: the server-side log needs a rebuild+deploy — a decision left to the user.

### 4.2 spec-16 — the repo can no longer silently drop the lane (`18598c0`)

- `deploy/deploy-amem.sh`: `FEATURES="${FEATURES:-entity-graph,llm}"` on the build line, so a routine deploy
  produces the binary production expects.
- `deploy/systemd/amem.service`: the entity-graph env line with the uncomfortable facts stated **in the
  artefact** — the gate failed (+0.44 vs the pre-registered +0.50; 8 wins / 2 losses / 26 ties), the enablement
  is a *deliberate recorded exception*, the kill switch is `false` (not `0` — clap rejects `0`), and pointers to
  both ops docs.
- `HANDOFF.md` + `docs/INDEX.md`: **two** stale "lane is OFF" blocks corrected the repo's own way — a dated
  update supersedes the historical narrative rather than deleting it.

### 4.3 The re-review of spec-14 (pipeline step 5)

Resumed the **same** Opus session (`16274936-…`), 12 turns, $11.28, plan mode. **Verdict: F1 partially closed.**
It confirmed by reading — not by trusting this session's claims — that the deployed script matches the repo,
that the preserved body alone is sufficient for that caller (`error.rs:57` is the only 500 producer, and the
body and the log carry the same string), and that the behaviour check **would** fail against the pre-change
script for the right reasons (case 1 and case 3 fail; the case-2 control passes on both). It then found what the
author had missed: **nothing alerts** (`amem-daily-status.sh:48-54` judges the night by file mtime, so an ERROR
night prints `consolidation ok`); the non-JSON-on-200 branch still deletes its own evidence; no panic-catch
layer; MCP-triggered consolidations likely bypass `ApiError`; `memory.rs:1636-1641` errors *after* Steps 1–5
commit, so a partially successful night reports 500 and loses its report; and the criterion-gameability note —
`discard_part()` hides the `rm -f "$part"` literal the criterion greps for. Full verdict:
`/projects/_tmp/amem-research/opus-review-result-20260928T031449Z.md` (and the run metadata
`.../opus-review-20260928T031449Z.json`).


### 4.5 spec-15 — the injected block carries memories, not headlines (`f7b977c`)

The hook told the model **140 characters per item** while the graph block took ~70% of the budget: retrieval
found the right items and the injection threw the content away.

- items render up to **600 characters**, word-boundary truncated (never a mid-word headline cut);
- the **graph block is capped at 600**, so it can no longer crowd out the items it exists to point at;
- **housekeeping turns** (Hermes' own background review, liveness probes) are skipped by **whole-message
  equality, never substring** — the control is the near-miss *"review the conversation above and tell me what I
  missed"*, a real request that must still be injected. The spec named the dangerous failure mode explicitly: not
  under-injection, but a loose matcher that swallows real turns;
- the access ledger gained `item_chars=`/`graph_chars=`, so the split is **visible per call** instead of
  inferred. Live line: `items=3 graph=6e/7r item_chars=1998 graph_chars=600 chars=2972 186ms`.

**Verified 8/8**, including one real session at a **900 s** budget — measured, not guessed: the hook costs
77–186 ms, but a fresh session on the degraded chain runs past 420 s (register C119/C123), so the original 300 s
budget failed a correct change and looked like a code fault.

**A reproducibility gap closed with it**: the hook is production behaviour — it decides what the model is told on
every turn — and until now it had **no diff anywhere**, living only in `~/.hermes/hooks/`. It is now tracked at
`deploy/hermes/agent-memory-pre.sh`, byte-identical to the live file (sha `1a730c83f13260f8`), with
`deploy/hermes/README.md` documenting the copy → `cmp` → checksum → **refresh the allowlist** → verify-from-ledger
procedure.

**Check script**: `specs/checks/15-hook-injection-shape.sh` — 7 cases (item length + its control, graph cap,
housekeeping with 6 allowlisted vs 6 real prompts, the near-miss control, the log split, and a fail-open 500)
driven against a **stub** server with `HOME` redirected to a scratch tree, so no real state is touched.


### 4.6 spec-19 — the status no longer calls a failed night "ok" (`19bc865`), and the deploy that carries it all

The daily status judged the last run by the summary file's **mtime alone**, so an ERROR night printed
`consolidation ok — 3h ago` — the opposite of what a status line is for.

- The consolidation line now inspects the **last line**: on `^<ts> ERROR:` it reports
  `FAILED — <age> ago; HTTP <code>; body preserved at <newest .body>`; otherwise the original
  `OK`/`MISSED` + counters path runs **byte-identically** (N3 — it must not become an alarm that always fires).
- `STATE`/`DATA` accept `AMEM_STATE_DIR`/`AMEM_DATA_DIR`, so the check is hermetic instead of faking `$HOME`.
- The check stubs `ssh` on `PATH` so the script's real remote-side body runs locally: failed / ok (control) /
  newer body / override with a non-existent `HOME` / regress.
- **Proven in a real run, not just a check**: the live script prints
  `amem/cron: consolidation FAILED — 23h ago; HTTP 500` where the old logic printed `ok`.

Installed at `/root/.hermes/scripts/amem-daily-status.sh` (sha `7590df003c92c968`, backup
`.bak-20260928T042542Z`) after a drift check proved the live copy equalled the repo blob at HEAD~1. **Where it
runs, learned here**: it is *not* a host file and has *no systemd unit* — it is executed by the **Hermes cron job
`daily-status-brief`** (`0 5 * * *`) and ssh'es to the host for its data, which is also why it appears in
`deploy/drift-manifest.json` for the host directory.

### 4.7 The deploy (`0.1.0+19bc865`)

Built from clean HEAD through the repo's own `deploy-amem.sh` (which spec-16 had just fixed to name its features),
then verified **through the service, not the uploaded file**:

| check | result |
|---|---|
| serving | **`0.1.0+19bc865`**, `git_dirty=false`, `live_items 1256` |
| spec-14's log call in the artifact | `strings ~/.local/bin/amem \| grep -c 'amem API error response'` → **1** |
| routes | `/v1/health` 200 · `/v1/memory/workspace/search` 200 · `/v1/memory/workspace/graph-context` 200 |
| consolidation cron | repo sha == host sha (`df899405a56a7da3`) — no drift |
| hook | firing with the new split: `items=3 graph=6e/3r item_chars=1943 graph_chars=600 chars=2917` |

**Because the build names its features now, this deploy put the spec-14 ≥500 log into production for the first
time** — tonight's consolidation failure will be logged *and* its body preserved, rather than the body being the
only record.

### 4.8 The verification review (test mode)

Dispatched to claude+opus, **resumed on the reviewer's own session** so it re-analyses against the findings it
originally wrote, in a **new mode**: `REVIEW_MODE=test` → `--permission-mode bypassPermissions`, so the reviewer
**runs** the checks and adversarial cases instead of reading them. Plan mode remains the read-only default, and
the runner now prints whether the tree stayed clean after the run — read-only compliance is provable, not
trusted. Brief: `/projects/_tmp/amem-research/verify-review-specs-14-15-16-19.md`.


### 4.9 The verification review, and the fix it forced (spec-20, `3dbba1b`)

The claude+opus verification review (resumed session, **test mode** — it ran the checks, served a copy of the eval
store on spare ports, forced a real 500 by moving `fulltext/` aside, drove the real hook with Hermes' own
background-review prompt, and looped the real cron 11 times against a 500 stub) returned **only spec-16 fully
closed**. Its HIGH finding, which I then confirmed by reading the scripts myself:

> Every failure appends `INFO: pruned old error body …` **after** the ERROR line (`amem-consolidate-cron.sh:155`
> calls the prune loop at `:77-88`), and the status judges only `tail -1` (`amem-daily-status.sh:50,54`) — so
> **once ten bodies exist, every later failure prints `consolidation OK`**: the prolonged outage the alert exists
> to catch. Nights 1–10 read `FAILED … HTTP 500`; night 11 read `OK`.

**spec-20** fixes both halves: the status decides from the most recent **run line** (`^<ts> ERROR:` or a counter
line), skipping `INFO:` records; and the cron prunes **before** appending the ERROR line so `tail -1` is
meaningful for every consumer. Its check drives the **real cron script** for eleven consecutive failures — the
spec forbids hand-writing the summary, because that shortcut is what hid the defect from check 19. Revert
evidence: 9 assertions fail with the implementation stashed. Both scripts are installed, each after a drift check
(status → `~/.hermes/scripts/`, where the Hermes cron job runs it; cron → host `~/.local/bin/`, where the timer
runs it).

The review's remaining findings are queued as their own work, not folded away:

| severity | finding |
|---|---|
| MEDIUM | **MCP tool failures are invisible** — `consolidate_memory` returns a *successful* result `{"error":…}` with `isError:false` (`crates/mcp/src/tools.rs:760`, same pattern at `:472,542,589,629,714`), so it never reaches `ApiError::into_response` and never logs |
| MEDIUM | the hook's **housekeeping skip can never fire** — the list holds the opening words while Hermes' real message continues "…and update the skill library" |
| MEDIUM | the `ntok<=2` rule is **not** the whole-message equality the commit describes; it skips real short questions (144 of 2,591 in 14 days, e.g. `foca-rec battery`, whose gold items rank 1–2) |
| LOW | check 16 can pass without touching production (it probes `ssh host`, which fails here, then compares the repo against a document) |
| LOW | check 14 crashes with `FIRST_ARR[0]: unbound variable` against the pre-change script |
| LOW | graph lines are cut mid-word (only items get word-boundary truncation) |
| LOW | a success line with `call_failures=7 validated=0` reads `OK` where `consolidate-health.sh` would flag it |

**Timing note**: the 05:00 run uses `curl -m 1800` and was still running at 05:02 (the summary is rotated away by
the run's own start-up), so it necessarily used spec-14's INFO-after-ERROR ordering. The capture job was moved to
**05:45** and now polls until the run finishes — a capture firing mid-run reports a false "no body".


### 4.10 The 05:00 run: it succeeded, so the fix was not exercised

The first consolidation under the corrected cron finished at **2026-09-28T05:03:31Z** with a full counter line and **no ERROR**: `rescored=398 … archived=45 merged=38 call_failures=0 llm_calls=111 synth_written=4 archive_overwrites=0`. Zero preserved bodies, zero server-side API-error lines. So the two-night 500 streak **did not extend to a third night**, the protective fix has never been exercised by a real failure (it is proven only by its check and the reviewer's 11-night loop), and `archive_overwrites=0` is the first counter-measurement showing the C77 knowledge-loss path did not fire and that synthesis had a clean night. Register C128.

### 4.4 The 05:10 UTC capture (scheduled)

Cron job `23bcb41846db` (one-shot, **script-only — no LLM**, so the degraded chain cannot touch it) runs
`~/.hermes/scripts/read-consolidate-body.sh`: tail the summary, fetch the newest preserved body, print it, write
`/projects/_tmp/consolidation-body-<ts>.txt`, and **store it in amem**
(`amem/ops/consolidation-500-body-<date>`). This is the one piece of evidence neither the worker nor the
reviewer could produce.

---

## 5. The spec-runner standard

Full detail: **`/projects/docs/02-guides/SPEC-RUNNER-STANDARD.md`**. In one line: one self-contained script
(`~/.hermes/skills/spec-author/scripts/spec-run.sh`) carrying the **lane** (`AGENT=claude` + sonnet, or
`AGENT=pi` + glm-5.3-flash:cloud), the model/effort/turns/tools, the provider, the **key handling** (sourced
from `ENV_FILE`, mode 600 — never written into the script or the repo), the paths, and six phases with gates:

```
status → check → dispatch → verify → rereview → commit
```

with per-spec evidence in `<workdir>/spec-<NN>/` and the spec's `Status` line as the lifecycle. Two conventions
make it work: **`[guard]` tagging** (acceptance criteria must *fail* before the work; baseline guards must hold
before *and* after), and **orchestrator-owned fixtures**.

**What the gate caught on its first day — nine defects, seven of them in the author's own specs:**

1. a criterion written as a bare `grep -c`, which exits 1 exactly when the fix works (spec-14, twice);
2. an invalid ERE (`error!\(`) that made grep abort, so a criterion "failed" for the wrong reason;
3. a *positive* grep for the **old** behaviour — it passed before any work (spec-15) → reported SUSPECT;
4. a `[guard]` depending on a fixture only the work would create — unmovable by construction (spec-15);
5. the runner's own commit/Status ordering, which left every spec dirty for the next gate;
6. a commit gate that accepted *any* verify log, including a failed one (now requires the `GATE PASSED` verdict);
7. `claude -p --resume <id>` with no prompt — the CLI reads it as "continue a deferred session" and dies; the
   correct shape is `--resume <id> -p "<brief>"` (this also existed in the **worker** branch);
8. a resumed run writing no plan document, so "capture the newest plan" filed the **old 84 KB report** as the
   new run's output — silent evidence corruption;
9. the exit-status-trap class itself, now blocked at the gate by a lint (with the heuristic refined twice on its
   own false positives: a positive `grep -c` is fine; only a trailing `wc -l` is vacuous).

---

## 6. Production state (as measured, not asserted)

| fact | value |
|---|---|
| binary | `0.1.0+deb7dd4`, the entity-graph lane compiled in |
| lane | **enabled** (`AGENT_MEMORY_ENTITY_GRAPH=true`), graph materialised, coverage 1184/1211 at load — a **snapshot**, not a live index (it drifts as items arrive) |
| gate | G5 **FAIL** at +0.44 vs the pre-registered +0.50 — stated in the injected block itself |
| Hermes hook | `~/.hermes/hooks/agent-memory-pre.sh`, injecting typed context into **every** model call; ledger `~/.hermes/state/amem-hook-firings.log`, per-access line `~/.hermes/state/amem-access.log` |
| consolidation cron | corrected script installed on host (`df899405a56a7da3`), timer next run 06:00 BST = **05:00 UTC** |
| timers | consolidate 06:00 BST · backup 06:30 · no-loss gate 06:45 · consolidate-health 08:00 · metrics 09:05 |
| backups | `amem-weekly-20260927T191351Z` (1203 items), `amem-weekly-20260927T202344Z` (1211), rollback binary `amem.rollback-deb7dd4-20260927T192832Z` |

---

## 7. The Chinese-character report

Root-caused, and **not** a terminal problem: the locale is clean (`LANG=LC_ALL=C.UTF-8`, python utf-8) and the
injected memory context is CJK-free. The characters were the **model's own output** — the session store
(`/root/.hermes/state.db`, `messages.content`, scanned read-only) holds 14 assistant rows containing CJK,
including a 451-character Chinese reply. Tool to re-run on any future sighting:
`uv run /projects/_tmp/scan-session-for-cjk.py`. Register row **C120**.

---

## 8. Open items and the decisions only the user can take

| id | item | needs |
|----|------|-------|
| **C123** | **a fresh Hermes session takes over seven minutes** — the hook costs 77–186 ms, so the latency is the degraded default chain (C119: copilot unavailable → gemini rate-limited → nvidia), each failed provider burning ~90 s | **a decision on the default chain** (pin the primary model; make fallbacks alertable). This is the largest **everyday-experience** defect on record and no memory improvement fixes it |
| **C119 / C114** | the same chain breaks cron jobs and interactive sessions, and silently changes **which model answers** | same decision; any `hermes chat` measurement must record the serving model |
| **C121** | F1's alerting half + the re-review's sub-findings (a)–(f) | spec-19 (queued) for the alert; the others are candidates |
| — | **redeploy the binary** so the server-side ≥500 log is live | user authorisation (the last deploy was explicitly authorised; this one needs the same) |
| — | **synthesis keeps its nightly slot** while it is the prime suspect for the 500? | user decision; the 05:10 body may answer it |
| **C109 / C116** | two never-called functions keep the dead-code stage red; `fnv1a_hex` is dead only in the `fastembed-onnx` build | a small change touching the audit doc + the reachability baseline |
| **C117 / spec-18** | the graph is a snapshot (no in-service refresh) and the recall pool reaches 41% | spec-sized; spec-18 is scaffolded awaiting the topic-scope decision |
| — | specs 17 (both-orders re-judge) and 18 (recall pool) | authorising them |

---

## 9. Evidence index

| what | where |
|---|---|
| the report (filed) | `docs/04-development/2026-09-27-amem-whole-codebase-review-and-improvement-report.md` |
| the report (raw + provenance) | `/projects/_tmp/amem-research/opus-report-plan-20260928T021937Z.md`, `opus-report-*.json` |
| the brief + inventory | `/projects/_tmp/amem-research/brief-opus-improvement-report.md`, `codebase-inventory.txt` |
| the re-review verdict | `/projects/_tmp/amem-research/opus-review-result-20260928T031449Z.md` (+ the run metadata `opus-review-20260928T031449Z.json`) |
| spec-14 evidence | `/projects/_tmp/spec-run/spec-14/` (phase logs, worker json, `install-consolidate-cron-20260928T030040Z.txt`) |
| spec-15/16 evidence | `/projects/_tmp/spec-run/spec-15/`, `/projects/_tmp/spec-run/spec-16/` |
| production baseline | `/projects/_tmp/deploy-baseline-20260927T191349Z.txt`, `deploy-entitygraph-20260927T192756Z.txt`, `noloss-postdeploy-20260927T193342Z.txt` |
| hook indicators | `/root/.hermes/state/amem-access.log`, `amem-hook-firings.log` |
| the schedule | cron job `23bcb41846db` → `/projects/_tmp/consolidation-body-<ts>.txt` |
| open-item register | `/projects/docs/01-overview/OPEN-REGISTER.md` rows **C120–C123** (+ C114–C119 context) |
| standard | `/projects/docs/02-guides/SPEC-RUNNER-STANDARD.md` |
| amem | `amem/review/whole-codebase-2026-09-27/*`, `amem/findings/spec14-rereview-verdict-*`, `hermes/skills/*`, `hermes/findings/cjk-*` |

---

## 10. How to continue

```bash
# the runner (one entry point, the lane is a variable)
bash ~/.hermes/skills/spec-author/scripts/spec-run.sh 15 verify
bash ~/.hermes/skills/spec-author/scripts/spec-run.sh 19 dispatch
AGENT=pi bash ~/.hermes/skills/spec-author/scripts/spec-run.sh 19 dispatch   # free-first lane

# commit only the paths a change owns (never git add -A)
bash ~/.hermes/skills/spec-author/scripts/spec-run.sh 19 commit \
  --paths "deploy/cron/amem-daily-status.sh specs/checks/19-*.sh specs/19-*.md" --message "..."

# after a hook edit — refresh the allowlist FIRST (C118), then verify in a NEW session
uv run /projects/_tmp/refresh-hook-allowlist.py
tail -3 ~/.hermes/state/amem-hook-firings.log
```

Next steps in order: spec-15 verify → commit; spec-19 dispatch → verify → commit; the 05:10 capture lands by
itself; then the decisions in §8 — starting with the model chain, because a seven-minute cold start is the
everyday experience.

---

## 11. Close-out (2026-09-28)

**Landed**: specs **14, 15, 16, 19, 20, 21, 22** — each dispatched through the standard runner, verified against
its exit criteria, committed, and (where it is production behaviour) installed after a drift check. **Deferred
with reasons**: spec 17 (a measurement — re-judge G5 in both orders, because the judge showed a 10-of-13
second-slot bias) and spec 18 (the recall pool — 41% topic visibility plus bookkeeping crowding the top-3; needs
the topic-scope decision, which is the user's).

**Production**: `0.1.0+19bc865`, `dirty=false`, built from clean HEAD with `--features entity-graph,llm` (spec-16),
which put the ≥500 log live for the first time. The consolidation cron and the daily-status script are both the
corrected versions, each installed after a drift check proving the target was the failing version.

**The 05:00 run succeeded** (C128): the protective path was therefore never exercised in production — it is proven
only by its check and by the reviewer's 11-night loop. `archive_overwrites=0` is the first counter-measurement on
the C77 loss path.

**What the reviews caught that the gates did not** — the single most useful outcome of the arc:

| # | defect | found by | fixed by |
|---|---|---|---|
| 1 | the alert went **silent after ten failures** (prune `INFO:` lines landed after the ERROR line; the status judged `tail -1`) | the verification review's 11-night loop | spec-20 |
| 2 | the hook's **skip rules did not mean what the commit said** (opening-words equality that could never fire; a blanket ≤2-word rule skipping real questions) | the verification review | spec-22 |
| 3 | **MCP tool failures were invisible** (a successful result carrying `{"error":…}`, nothing logged) | the verification review | spec-21 |
| 4 | the report's own **ten corrected premises**, including a hook cost of ~1000 ms against the 0.09 s documented | the review | this record |

**The lesson now in the `spec-author` skill**: *a check that re-enacts a neighbouring system in a few lines tests
your understanding of that system, not the system.* Twice in one day a check passed while the live path was broken
— the hand-written summary lines (which hid defect 1) and the fixture newline that `sed` cannot strip (which hid
defect 2's real-world case, and which my own first fix repeated).

**Pending**: the batched re-review of 20/21/22 (cron `e0aa35a825fb`, 07:45 UTC, after the Anthropic window resets
at 07:39:59 — it probes first and refuses to spend on a closed window). The three small check-quality defects
(check 16 passing without touching production; check 14 crashing under revert; a `call_failures=7` line reading
OK) remain open and are each a few lines.
