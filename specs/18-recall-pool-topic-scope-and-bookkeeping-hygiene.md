# amem — spec-18: recall must not waste top-3 slots on bookkeeping, and the pool scope is a measured decision
#: depends=- status=pending block=-

- **Project**: `/projects/amem`
- **Priority**: the hook injects 3 items into every model call; if a slot is spent on an activity echo
  ("TASK START … got 3 hits"), the model loses knowledge *and* pays tokens for the loss. This is the highest-ranked
  source of everyday utility in the report (§2.3 rank 1-2), and it is cheap.
- **Status**: READY TO DISPATCH — **R1 (hygiene) is implementable now; R2 (scope) is gated on a user decision**
- **Source**: `docs/04-development/2026-09-27-amem-whole-codebase-review-and-improvement-report.md` §2.3 and §F3/F4
- **Depends-On**: none.

---

## Verified Premises

- **CONFIRMED (measured 2026-09-28, live service)** — the hook searches ONE topic:
  `GET /v1/memory/workspace/catalog` returns **525 items** while `/v1/health` reports **live_items 1277**.
  **525 / 1277 = 41.1%** — the report's F3 figure, reproduced today. The rest of the store
  (`amem/*`, `hermes/*`, `pii/*`, `claude-pi-delegation/*`, `pidag/*`) is invisible to automatic recall.
- **CONFIRMED** the hook writes one line per invocation to `~/.hermes/state/amem-access.log` carrying the query and
  the injected size, and `~/.hermes/state/amem-gate/*.query` holds the delivered message. Both are the measurement
  surface for R1 — no new instrumentation is needed.
- **CONFIRMED** `deploy/hermes/agent-memory-pre.sh` holds the injection policy: `MAX_CTX` (4000 default),
  `ITEM_CHARS=600`, `GRAPH_CHARS=600` with a ≤25% clamp, `k=3`, and the housekeeping skip (spec-22).
- **CONFIRMED** the hook fails **open** — an unreachable service injects nothing and never errors (spec-15 check).
- **INFERRED** the share of bookkeeping among *injected* keys is measurable from the access log only if the log
  records the injected keys; it records sizes and the query. The implementer must therefore measure at the source
  the hook calls (the same search it performs, with the same `k`), not from the log alone — the acceptance test
  below states the exact command.

---

## Overview

Two defects with one cause: **the injection does not distinguish knowledge from bookkeeping, and it can only see
41% of the store.**

- **F4 (hygiene)** — `workspace/activity/*` items are agent bookkeeping: "TASK START … got 3 hits", "task
  completed … turn=… model=… exit=…". They match a query by wording but carry nothing a model can use. When one
  lands in the top-3 it displaces an item the user actually wanted, and the model pays ~600 chars for it.
- **F3 (scope)** — recall is confined to the `workspace` topic, so `amem/*` (the project's own hard-won findings),
  `hermes/rules/*`, `pii/*` and `pidag/*` are unreachable automatically. The user's stated goal — *"storing
  insights about our conversations and retrieving relevant data when working as an assistant or when
  implementing"* — is not served while the most valuable topics are outside the pool.

The report ranks **hygiene above widening** (§2.3): freeing a slot costs nothing and cannot make results worse,
whereas widening the pool can add off-topic hits. So this spec does hygiene as **R1**, and makes scope a
**measured decision** as **R2** rather than a guess.

---

## Requirements

### Functional

- **R1 (hygiene — excludes bookkeeping from the injected pool)**: the hook's search must not return items whose
  key matches the bookkeeping namespace (`workspace/activity*`) in place of knowledge. Two acceptable mechanisms,
  and the choice is the implementer's to justify: exclude the namespace at query time, or over-fetch and filter
  before the top-3 is filled. **Over-fetching alone is not sufficient** — the filter must guarantee that the three
  injected items are non-bookkeeping whenever three such items exist.
- **R1-CONTROL (the near-miss)**: a *non*-bookkeeping item that merely mentions activity ("what did the last
  consolidation archive?") must still be retrievable and injectable. A rule that suppresses anything containing
  "activity" is the over-application bug and fails this control.
- **R2 (scope — a MEASURED decision, not an implementation)**: produce the number that decides whether recall
  should search beyond `workspace`: the **share of real recent turns whose best judged item lies outside the
  `workspace` topic**. Method: take the last N delivered messages from `~/.hermes/state/amem-gate/*.query`
  (N = 30, or all from the last 7 days, whichever is smaller), run the hook's own search twice — once scoped to
  `workspace`, once with no topic restriction — and, for each turn, judge whether the unrestricted result set
  contains a clearly better item than the restricted one. Report the share, with the per-turn evidence.
  **R2 produces a number and a recommendation; it does not change the default scope.**
- **R3 (no regression in the injected block)**: the block's shape stays spec-15/spec-22 compliant — items capped at
  600 chars with word-boundary truncation, graph capped at ≤25% of `MAX_CTX`, housekeeping prompts still skipped,
  empty message still skipped, service unreachable still fails open.

### Non-Functional

- **N1**: the live store is **read-only** for this work — all measurement on a copy, or with read-only calls
  (`search`/`catalog`); nothing may write to `/home/*/.local/share/amem`.
- **N2**: no new runtime dependency; the hook stays a self-contained bash script (no new binary).
- **N3**: the hook's latency must not regress materially — it is on the path of EVERY model call. The
  over-fetch/filter approach must not turn one search into several serial ones; if it does, the implementer must
  report the measured cost rather than hide it.

---

## Architecture

```
                    query (user turn)
                          │
        ┌─────────────────┴──────────────────┐
        │  hook: search topic=workspace,     │
        │  over-fetch k' > 3                 │
        └─────────────────┬──────────────────┘
                          │ results
              ┌───────────┴────────────┐
              │ filter: drop keys in   │   ← R1 (hygiene)
              │ workspace/activity*    │
              └───────────┬────────────┘
                          │ first 3 non-bookkeeping
                          ▼
                   injected items (≤600 chars each) + graph block (≤25%)

  R2 (separate, no code path): restricted vs unrestricted search over real turns → a share, reported.
```

**Key decision — filter at injection, not in the store.** Deleting or re-tagging the activity items would destroy
the audit trail the user asked for ("on every task we must have context!") and is irreversible on live data.
Bookkeeping keeps existing; the *injection* stops choosing it. **Rejected:** (a) deleting activity items;
(b) demoting them in ranking (ranking changes need the §2.4 measurement and would apply globally, including to
deliberate "what did I do yesterday" queries); (c) widening the pool first — the report ranks hygiene higher.

**What this spec is not**: not the retention/reward change (F7), not the BM25 ghost work (F8), not the graph
sections, not a ranking change.

---

## TDD Contract

| id | check | given | expects |
|----|-------|-------|---------|
| R1 | `specs/checks/18-bookkeeping-filter.sh` | a stub search returning 3 bookkeeping + 2 knowledge items, k=3 | the 3 injected items are the knowledge ones; **no** `workspace/activity*` key appears |
| R1-CONTROL | same script, case 2 | a stub returning 3 knowledge items, one mentioning "task completed" in its *body* | all 3 injected (a body match must not suppress) |
| R1-CONTROL-2 | same script, case 3 | a stub returning ONLY bookkeeping items | the hook injects fewer than 3 rather than erroring, and says so in the access log |
| R3 | `specs/checks/15-hook-injection-shape.sh` and `specs/checks/22-hook-skip-rules.sh` | unchanged | both still pass |
| R2 | `specs/checks/18-scope-share.py` | 30 delivered messages + a copy of the store | prints the share of turns where unrestricted search has a better item, with per-turn evidence |

**R1 is the acceptance test.** The plausible-but-wrong implementation is "request 10 results instead of 3" — it
looks like a fix, it passes a naive "is a knowledge item present" check, and it leaves the top-3 full of
bookkeeping when bookkeeping outnumbers knowledge in the top 10. The check asserts the **injected three**, not
that bookkeeping exists anywhere in the response. **Falsify at the site the check reaches:** revert the filter
and confirm case 1 FAILS (bookkeeping appears in the injected block).

---

## Exit Criteria

- [ ] `bash specs/checks/18-bookkeeping-filter.sh` — 3 cases: filtered, body-mention control, all-bookkeeping (R1)
- [ ] `bash specs/checks/15-hook-injection-shape.sh` — still passes (R3)
- [ ] `bash specs/checks/22-hook-skip-rules.sh` — still passes (R3)
- [ ] `python3 specs/checks/18-scope-share.py` — prints the share + per-turn evidence (R2)
- [ ] `grep -c 'activity' deploy/hermes/agent-memory-pre.sh` — at least 1 (R1 is actually implemented)
- [ ] `! grep -qE 'DATA_DIR=/home/|/home/[a-z]+/\.local/share/amem' deploy/hermes/agent-memory-pre.sh` [guard] — never writes the live store (N1)
- [ ] `bash -n deploy/hermes/agent-memory-pre.sh` [guard] — syntax (N2)
- [ ] the hook's measured latency is reported, one line, before/after (N3)

**Prose criteria**:

1. State which mechanism was chosen (query-time exclusion vs over-fetch+filter) **and the measured latency cost**;
   if the cost exceeds 25% of the hook's baseline, say so plainly rather than declaring N3 met.
2. For R2, paste the per-turn evidence for at least the 3 turns with the largest difference between restricted and
   unrestricted results — those are what the user's decision will rest on.
3. Report the before/after injected-key composition (how many of the top-3 were `workspace/activity*`), raw.

---

## Guardrails

- **G1 — do NOT edit this spec.** If a premise is wrong, STOP and report which.
- **G2 — do NOT commit.** Leave work in the working tree. The hook is installed by the orchestrator after a
  drift check (it is tracked at `deploy/hermes/agent-memory-pre.sh`).
- **G3 — do NOT write to the live store**, and do NOT delete or re-tag activity items (N1; the audit trail is a
  user requirement).
- **G4 — do NOT change the default topic scope.** R2 measures and recommends; the change is a user decision.
- **G5 — no hardcoded absolute paths** in anything committed; run artifacts under `/projects/_tmp/`.
- **G6 — report raw output, never summed totals.**

### Error handling expectations

If the search returns nothing, or the service is unreachable, the hook must **fail open** exactly as it does today
(inject nothing, never error) — spec-15's control. A filter that turns "no results" into "error" would break every
model call during an outage. The all-bookkeeping case (R1-CONTROL-2) must inject fewer than three items and record
that fact, not pad the block to reach three.

---

## Files to Modify

| File | Change |
|------|--------|
| `deploy/hermes/agent-memory-pre.sh` | R1 — the injected three exclude `workspace/activity*` |
| `specs/checks/18-bookkeeping-filter.sh` | new — R1 + its two controls |
| `specs/checks/18-scope-share.py` | new — R2 measurement |

**Not modified**: `crates/**`, the store, the ranking, `specs/checks/15-*` and `22-*`.

---

## Appendix — the finding as filed

`docs/04-development/2026-09-27-amem-whole-codebase-review-and-improvement-report.md` §2.3 ranks the sources of
everyday utility: **1. injection policy** ("Retrieval already finds gold 90% of the time in G5 conditions, and the
hook discards the content"), **2. retrieval scope and pool hygiene** ("41% visible; 15% of the visible pool is
bookkeeping; `TASK START` echoes queries"). F4's confirming measurement is "share of injected keys under
`workspace/activity*`"; F3's is "fraction of real turns whose best judged item is outside `workspace` visibility".

---

## REVIEW-EXTENSION — provenance, gate, and inherited rules

- **Owner of judgement**: the orchestrator. **Executor**: claude+sonnet for the implementation; R2's judgement of
  "clearly better item" is a measurement, so it needs a stated rule up front (see R2) rather than taste.
- **Read first, in this order**: the report §2.3 + §F3/F4, then `deploy/hermes/agent-memory-pre.sh`,
  `specs/checks/15-hook-injection-shape.sh`, `specs/checks/22-hook-skip-rules.sh`.
- **Labelling rule**: premises are marked **CONFIRMED** (read/ran, e.g. the 525/1277 measurement) or **INFERRED**.
- **Acceptance test + CONTROL**: `18-bookkeeping-filter.sh` case 1 is acceptance; cases 2 and 3 are the controls
  that catch over-application and the padded-to-three failure.
- **Hook traps (both cost a session):** refresh the allowlist record before verifying (register C118) and budget
  ≥900 s for any criterion that runs a real `hermes chat`.
- **Gate, frozen in advance**:

| what is measured | corpus | threshold | decided before the run? | if it FAILS |
|---|---|---|---|---|
| injected top-3 containing a `workspace/activity*` key | stub cases | **0** | YES (2026-09-28) | the filter is not doing its job |
| R2: share of turns better served by an unrestricted search | 30 real turns | report it; **no threshold** — this is the input to the user's decision | YES (2026-09-28) | n/a (informational) |

- **Re-review**: resume the review session and map back to §F3/F4.
