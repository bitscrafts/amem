# amem — spec-15: the injected block must carry memories, not headlines
#: depends=- status=done block=-

- **Project**: `/projects/amem` (plus one file outside it: the Hermes hook)
- **Priority**: this is the cheapest change that alters every model call. Retrieval already finds the right items (gold in top-5 on 36/40 G5 questions) and the injection throws the content away.
- **Status**: DONE — committed 20260928T041223Z · *(lifecycle: SPECIFIED → IN PROGRESS on dispatch → IMPLEMENTED — awaiting review → DONE after the orchestrator commits and updates HANDOFF.md)*
- **Source**: `opus-review` → `docs/04-development/2026-09-27-amem-whole-codebase-review-and-improvement-report.md` §F2 + §F12 + §2.2 (Q2 recommendation) + §3.4 (the fastest demonstrable win)
- **Depends-On**: none. Complements spec-16 (the repo/deploy drift); does not require it.
- **Owner of judgement**: the orchestrator (this file). **Executor**: sonnet — implement §Requirements exactly, run every Exit Criterion, do **NOT** commit, do **NOT** edit this spec.
- **Read first, in this order**: the report §F2, §2.2, §3.4; `~/.hermes/hooks/agent-memory-pre.sh` (the whole file, ~250 lines)

## Verified Premises

CONFIRMED by reading `~/.hermes/hooks/agent-memory-pre.sh` on 2026-09-27 (allowlist entry approved that day):

- **CONFIRMED** `:155` — the search is issued with `--data-urlencode "k=3"`.
- **CONFIRMED** `:184` — each result is rendered as `((.content // "")[0:140])`: **140 characters of content**.
- **CONFIRMED** `:70` — `GRAPH_CHARS=1600` caps the graph block, which is therefore up to ~70% of the 2044–2634
  chars the hook injects (measured in `~/.hermes/state/amem-access.log`).
- **CONFIRMED** `:230` — `MAX_CTX=4000` caps the whole injected block.
- **CONFIRMED** `~/.hermes/state/amem-access.log` recorded ~1023/1069/1129 ms on three of four accesses — the
  hook is ~10× the cost documented in `docs/ops/HERMES-GRAPH-CONTEXT-HOOK.md`.
- **CONFIRMED** (C118, this repo's register) a hook is **silently skipped in already-running sessions** while its
  allowlist record is stale → verification MUST use a **fresh** session.

## Overview

Every model call in Hermes receives a memory block. Today that block is 3 item **headlines** (140 chars each,
so a truncated opening line, usually without the finding) plus up to 1600 chars of entity-graph lines. The model
therefore sees pointers where it needs facts, and the graph — the lane the judged gate already failed at
+0.44 vs +0.50 — takes ~70% of the budget. This spec rebalances the block toward the items: more content per
item, a capped graph share, and no injection at all for turns that cannot use memory (the "review the
conversation above and update the skill library" housekeeping prompts). It changes **no** retrieval ranking and
touches **no** Rust code.

## Requirements

### Functional

- **R1 (items carry content)**: each injected item renders up to `ITEM_CHARS` (default **600**) of content,
  truncating on a word boundary and appending `…` when truncated. The item key, the content and the tag/kind
  remain visible; the item's date/kind line (see R4) is preserved.
- **R2 (graph is a minority of the budget)**: the graph block is capped so that it can never exceed
  **25%** of the injected block; default `GRAPH_CHARS=600` with a runtime clamp `GRAPH_CHARS = min(600,
  MAX_CTX/4)`. Everything else about the graph call (route, `k=6`, the header text with the verdict) is
  unchanged.
- **R3 (housekeeping turns are not injected)**: when the user message matches the housekeeping allowlist
  (case-insensitive, whole-message patterns: `review the conversation above`, `update the skill library`,
  `say only ok`, `pong`, an empty/≤2-token message, and the two literal test ids `ledger-check`,
  `indicator-test*`), the hook emits **no** `{"context": …}` at all — no search, no graph call. Anything else
  is injected exactly as before. The allowlist is a named constant with a comment saying why each entry is safe.
- **R4 (attribution)**: each injected item line carries its item's **date and kind** when the metadata is
  present (`YYYY-MM-DD`, `type:*` tag), so the model can weigh stale against current. No new fields are
  requested from the service beyond what the search response already returns.
- **R5 (the kill switch and the ledger stay)**: `AGENT_MEMORY_GRAPH_IN_CONTEXT=0` disables the graph block as
  today; `~/.hermes/state/amem-access.log` keeps one line per access, now also recording `item_chars` and
  `graph_chars` separately so the share is measurable.

### Non-Functional

- **N1**: fail-open is unchanged — any error, empty or non-200 response contributes nothing and never an error
  message in the context.
- **N2**: the hook's added latency stays within +20% of today's measured value for a real turn; no new
  external command beyond `jq`/`curl`/`date`/`awk` (already used).
- **N3**: no change to the search request other than the added fields already returned (no `k` change for
  items; the graph keeps `k=6`).
- **N4**: nothing in the amem repo is modified by this spec (the repo-side drift is spec-16).

## Architecture

```
pre_llm_call ─► read user_message
                 ├─ housekeeping? ──► emit nothing (R3)  [no curl at all]
                 └─ else:
                     GET /search?k=3 ──► render 3 items × ITEM_CHARS (+date/kind)   (R1,R4)
                     GET /graph-context?k=6 ──► render, then CAP to min(600, MAX_CTX/4) (R2)
                     CAP the whole block to MAX_CTX, item share first                 (N1)
                     emit {"context": …}; append one access-log line with the split     (R5)
```

**Key decision — rebalance, do not remove.** The report's recommendation is to keep the graph as an opt-in
pointer and shrink it: G4 = 71.1% (the graph holds something) while G5 = +0.44 (below the +0.50 bar), and 8W/2L
is "small, probably positive, not established". Rejected alternative: dropping the graph block. Rejected
alternative: raising `k` — the pool problem is topic scope (spec-18), not result count.

**What this spec is not**: not the topic-scope fix (F3), not the bookkeeping-hygiene fix (F4), not a ranking
change, not a re-judge of G5 (spec-17).

## Files to modify

| File | Change |
|------|--------|
| `~/.hermes/hooks/agent-memory-pre.sh` | `ITEM_CHARS=600` + word-boundary truncation (R1); `GRAPH_CHARS=600` clamped to `MAX_CTX/4` (R2); the housekeeping allowlist (R3); date/kind in the item line (R4); the access-log split (R5) |
| `docs/ops/HERMES-GRAPH-CONTEXT-HOOK.md` | update the documented cost (measured ms, the new split) and the new knobs — the current "~0.09 s" figure is wrong (premise above) |
| `specs/checks/15-hook-injection-shape.sh` | **new**: the offline check (R1/R2/R3/R5) described in the TDD contract |

**Not modified**: anything under `crates/` (no Rust change), the graph route, the gate/ledger/session-end hooks,
`~/.hermes/shell-hooks-allowlist.json` (the orchestrator refreshes the mtime after review).

## TDD Contract

| id | test | given | expects |
|----|------|-------|---------|
| R1 | `specs/checks/15-hook-injection-shape.sh` case `item-length` | a stub search response with a 2000-char item | the rendered item content is exactly ≤600 chars, ends on a word boundary with `…`, and the key is present |
| R1-CONTROL | case `short-item` | an item of 200 chars | rendered in full, **no** `…`, no truncation |
| R2 | case `graph-cap` | a stub graph response of 5000 chars with `MAX_CTX=2000` | the graph portion is ≤500 chars and the item portion keeps the remaining budget |
| R3 | case `housekeeping` | the 6 allowlisted messages **and** 6 real work prompts from `state.db` | the 6 allowlisted produce EMPTY stdout; all 6 real prompts produce a context block |
| R3-CONTROL | case `near-miss` | "review the conversation above and tell me what I missed" (a real request) | **must still be injected** — this is the over-application bug: a loose matcher that swallows real turns |
| R5 | case `log-split` | one injected access | the access log line contains `item_chars=` and `graph_chars=` and they sum with the fixed text to the printed `chars=` |

**R3's control is the acceptance test.** The dangerous implementation is not "nothing is injected" — it is
"housekeeping detection that also swallows real requests", which silences memory for the user with no visible
error. The near-miss case must be in the fixture set, and the spec's fixture file must list the prompts with a
comment for each.

**Where to revert to falsify:** revert the allowlist match site for R3/R3-CONTROL, the truncation call for
R1/R1-CONTROL, the clamp line for R2 — each revert must make exactly its own test fail.

## Exit Criteria

- [ ] `bash /projects/amem/specs/checks/15-hook-injection-shape.sh` — all cases pass (this is the acceptance test)
- [ ] `bash -n ~/.hermes/hooks/agent-memory-pre.sh` — syntax clean [guard]
- [ ] `grep -c 'ITEM_CHARS=600' ~/.hermes/hooks/agent-memory-pre.sh` — prints `1`
- [ ] `grep -c 'GRAPH_CHARS=600' ~/.hermes/hooks/agent-memory-pre.sh` — prints `1`
- [ ] `! grep -q '0:140' ~/.hermes/hooks/agent-memory-pre.sh` — the old 140-character truncation is gone (this is the negative form: a positive grep for the OLD text would 'pass' before the work and prove nothing)
- [ ] `AGENT_MEMORY_GRAPH_IN_CONTEXT=0 bash ~/.hermes/hooks/agent-memory-pre.sh < specs/checks/15-payload.json` — a valid `{"context": …}` with **no** `[entity-graph context` in it (R5/N1 control) [guard]
- [ ] `timeout 900 hermes chat -q "what did we decide about the entity graph lane?" -v --accept-hooks --max-turns 1 2>&1 | grep -cE '\[amem\].*item_chars='` — prints `1` with an `item_chars=` split **in a freshly started session** (C118: a running session may still be skipped), and the printed line shows `item_chars=` > 0
- [ ] `! git -C /projects/amem status --porcelain | grep -qE '^ M crates/'` — no Rust file touched (N4) [guard]

**Fixture ownership (orchestrator, 2026-09-28).** `specs/checks/15-payload.json` is test INPUT and was created by the orchestrator before dispatch, not by the implementer: the kill-switch control reads it, and a [guard] criterion that depends on a file the work itself creates can never hold pre-implementation — the standard `check` gate caught exactly that here.

**Criterion 7 budget (orchestrator, 2026-09-28).** Raised `timeout 300` → `timeout 900`, measured not
guessed: the hook itself costs 77–186 ms, but a fresh `hermes chat` session on the current degraded default
model chain (register C119: copilot unavailable → gemini rate-limited → nvidia) burns a provider timeout per
fallback, so a one-turn session ran past 420 s without finishing. The criterion's SUBSTANCE was already
proven — the session `20260928_034905_0e524a` fired the hook and the access ledger records
`items=3 graph=6e/7r item_chars=1998 graph_chars=600 chars=2972` — the budget, not the hook, was wrong.

**Criterion rules:** the first backticked span is the command. The `0:140` grep and the `ITEM_CHARS` greps
**fail on the pre-implementation tree** (orchestrator verified: no `ITEM_CHARS`, `0:140` present → prints 1).
The behavioural criteria are the acceptance test; the greps are structural guards, not evidence of behaviour.

**Prose criteria:**

1. Paste the **actual injected block** for one real query before the change and after it (both from a fresh
   `hermes chat -v`), showing the item content growing from a headline to a readable finding.
2. Paste the access-log lines for both runs and the `item_chars`/`graph_chars` split.
3. Report the measured hook latency for 3 real calls after the change (the access log has ms/call).

## Gate, frozen in advance

| what is measured | corpus | threshold | decided before the run? | if it FAILS |
|---|---|---|---|---|
| item share of the injected block | 10 real turns, fresh sessions | `item_chars / chars >= 0.60` today it is ~0.30 | YES (2026-09-27) | keep the change only if the report's ICU harness (§2.4) says the block is more useful — and say so explicitly rather than keeping it on faith |

## Guardrails

- **G1 — do NOT edit this spec.** If it is wrong, STOP and report.
- **G2 — do NOT commit** anything, in any repo.
- **G3 — back up the hook first**: `cp ~/.hermes/hooks/agent-memory-pre.sh ~/.hermes/hooks/agent-memory-pre.sh.bak-<ts>` and print the path in your report.
- **G4 — do NOT touch the gate (`agent-memory-gate.sh`), the ledger or the session-end hook.** They are load-bearing for other guarantees.
- **G5 — do NOT change the search parameters** (`k=3` for items, topic `workspace`) — that is spec-18's decision.
- **G6 — do NOT write to the live store**, and do not run `amem` CLI commands against it.
- **G7 — report raw output, never summed totals.**
- **G8 — report a wrong premise rather than coding around it.** If a premise above is false, STOP.

### Error handling expectations

Fail-open: a stub server that hangs, returns 500, or returns invalid JSON must produce either the items-only
block or nothing — never a partial `{"context": …}` with a broken JSON body, and never an error message in the
context. Add a fixture case for a 500 search and assert empty stdout.

## Rollback

`cp ~/.hermes/hooks/agent-memory-pre.sh.bak-<ts> ~/.hermes/hooks/agent-memory-pre.sh`; the orchestrator then
refreshes the allowlist mtime (C118) — a hook whose recorded mtime is stale is **silently skipped**.

---

## Appendix — the finding as filed (from `/projects/amem/docs/04-development/2026-09-27-amem-whole-codebase-review-and-improvement-report.md`)

> **F2 | The model receives headlines, not memories.** The hook injects **k=3 items at 140 chars of content each**,
> plus a graph block of up to 1600 chars. At the measured 2044–2634 chars per call, the graph block is **about 70%
> of what the model sees**. Retrieval itself is good: gold was in the top 5 on 36/40 questions in G5. The
> injection throws that content away.
>
> **§3.4 fastest demonstrable win:** *P2 hook change: 600-char items + a capped graph block + skip housekeeping
> calls — visible in the next `hermes chat -v` and the access log. Back up the hook first; keep the env kill
> switch; confirm in a fresh session (C118).*

---

## REVIEW-EXTENSION — provenance, gate, and inherited rules

- **Owner of judgement**: the orchestrator (this file). **Executor**: sonnet (claude + sonnet).
- **Labelling rule**: mark every premise CONFIRMED or INFERRED.
- **Acceptance test + CONTROL**: required — R3's near-miss case (the over-application bug).
- **Falsify at the site the test reaches.**
- **Re-review**: when it lands, resume the Opus session `16274936-287a-4026-b676-77a409989daa` with
  `templates/re-review-brief.md` and map changes back to F2/F12.
