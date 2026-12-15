# amem — spec-22: the hook's housekeeping rules must mean what they say
#: depends=- status=done block=-

- **Project**: `/projects/amem` (+ the hook it tracks at `deploy/hermes/agent-memory-pre.sh`)
- **Priority**: two rules in the hook do **not** do what the commit and the comments claim: one can never fire,
  and the other skips real questions. The commit `f7b977c` is therefore inaccurate, which is its own defect.
- **Status**: DONE — committed 20260928T053146Z · *(lifecycle: SPECIFIED → IN PROGRESS → IMPLEMENTED — awaiting review → RE-REVIEWED → DONE)*
- **Source**: the verification review's defects 3 and 4 (`/projects/_tmp/amem-research/opus-review-result-20260928T043210Z.md`), register row C126.
- **Depends-on**: spec-15 (`f7b977c`) — this corrects it.

## Verified Premises

1. **The housekeeping list can never match the prompt it was written for.** CONFIRMED
   `deploy/hermes/agent-memory-pre.sh:114-120` holds the entries `"review the conversation above"` and
   `"update the skill library"`; `is_housekeeping()` compares the **whole normalised message** for equality
   (`:129-131`). Hermes' actual background-review message continues past those words (*"Review the conversation
   above and update the skill library. Be ACTIVE…"*), so equality never holds and the reviewer measured the hook
   still injecting into it (2,586 chars).
2. **The length rule is not the rule the commit describes.** CONFIRMED `:132-135`: after the list check,
   `ntok=$(printf '%s' "$norm" | wc -w); [ "$ntok" -le 2 ] && return 0` — every message of two words or fewer is
   treated as housekeeping. Commit `f7b977c` describes the skip as *whole-message equality*; the length rule is a
   different mechanism with a different failure mode.
3. **That rule skips real content.** CONFIRMED by the reviewer against real data: 144 of 2,591 user messages in
   the last 14 days have ≤2 words, and some carry real requests — `check pidag!`, `or gemini-3.6-flash?`,
   `026-codebase-analysis-and-phase5-plan.md ??`. Driving the hook with `foca-rec battery` produced
   **no injection**, while a search on the store copy returns its gold items at ranks 1–2.
4. **A skip is currently unobservable.** CONFIRMED: `is_housekeeping` returns a bare status and the hook exits
   (`:138`); the access ledger records one line per **injection**, so a skip leaves no trace at all — the same
   blind spot class as an unlogged 500.

## Requirements

### Functional

- **R1** — the housekeeping match must be **whole-message equality against the real text Hermes sends**. Capture
  that text into the repo as a fixture (`specs/checks/22-hermes-background-prompt.txt`) and match the fixture
  **exactly**; the short forms (`say only ok`, `pong`, `ledger-check`) stay as they are. A prompt that Hermes
  changes then fails **closed** (it gets injected) rather than silently continuing to never match.
- **R2** — the blanket `ntok<=2` rule is **removed**. A short message with content must be injected (premise 3).
  The remaining skips are: an empty/whitespace-only message, and an exact match from R1's list.
- **R3** — every skip must be **recorded** in the access ledger with its reason, e.g.
  `[amem] skipped=housekeeping chars=0 3ms q="…"` / `skipped=empty`, so "invoked and injected nothing" is
  distinguishable from "never invoked" (the ledger's existing purpose).
- **R4** — the hook's own comments and the corresponding commit message must state the rules as implemented: the
  equality list, the empty case, and the ledger's skip line. (A comment that describes a different rule is the
  defect this spec exists to close.)

### Non-Functional

- **N1** — the injection path is untouched for a real request: `ITEM_CHARS=600`, `GRAPH_CHARS=600`, the ledger
  split, the fail-open behaviour and the kill switch all keep working; spec-15's checks keep passing.
- **N2** — POSIX shell, no new dependency, no new network call; the hook stays outside the repo's build.
- **N3** — no new false skip: the hook must inject for every message that is not empty and not an exact R1 match.

## Architecture

```
message
  ├── empty/whitespace      → skip, ledger "skipped=empty"            (R2, R3)
  ├── == fixture (R1)       → skip, ledger "skipped=housekeeping"     (R1, R3)
  └── anything else         → SEARCH + INJECT (short ones included)   (R2)
```

**Key decision — match a captured fixture, not an opening phrase.** Matching a prefix is what spec-15
deliberately avoided (its control: *"review the conversation above and tell me what I missed"* is a real request).
A fixture of the real prompt keeps equality's safety and makes a future Hermes prompt change a **visible** failure
(we start injecting into housekeeping) instead of an invisible one (the skip never fires, and nobody notices).

## TDD Contract

| id | case (in `specs/checks/22-hook-skip-rules.sh`, driving the REAL hook) | given | expects |
|----|------|-------|---------|
| R1 | `real-prompt` | the captured Hermes background prompt (the fixture) | **no** injection; ledger line says `skipped=housekeeping` |
| R2 | `short-real` | `check pidag!`, `foca-rec battery` | **injected** (≥1 item) |
| R2-control | `near-miss` | `review the conversation above and tell me what I missed` | **injected** (spec-15's control, preserved) |
| R2 | `empty` | `""` and `"   "` | no injection; ledger says `skipped=empty` |
| R3 | `ledger` | one skip and one injection | both recorded, each with its reason; the injection line keeps `item_chars=`/`graph_chars=` |
| N1 | `injection-unchanged` | a normal request | `item_chars` ≈600/item, `graph_chars` ≤600 (spec-15's shape intact) |

**The requirement a plausible implementation satisfies in appearance only**: adding the *long* prompt text as one
more entry in the existing array — that fixes `real-prompt` only until Hermes edits a word, and it is exactly the
brittleness the fixture exists to expose. The check must read the fixture from the repo so the coupling is visible.

## Exit Criteria

- [ ] `cd /projects/amem && bash specs/checks/22-hook-skip-rules.sh` — all six cases pass
- [ ] `cd /projects/amem && ! grep -q 'ntok' deploy/hermes/agent-memory-pre.sh` — the blanket length rule is gone (R2)
- [ ] `cd /projects/amem && grep -c 'skipped=' deploy/hermes/agent-memory-pre.sh` — prints at least `2` (R3: both reasons recorded)
- [ ] `cd /projects/amem && bash -n deploy/hermes/agent-memory-pre.sh` [guard] — syntax OK
- [ ] `cd /projects/amem && bash specs/checks/15-hook-injection-shape.sh` [guard] — spec-15's seven cases still pass (N1)
- [ ] `! git -C /projects/amem diff --name-only | grep -qE '^(crates/|deploy/cron/)'` [guard] — no Rust and no cron change

**Criterion rules:** the first backticked span is the command. Acceptance criteria fail on the
pre-implementation tree (the check and the fixture do not exist; `ntok` is present). `[guard]` criteria hold
before and after.

## Files to modify

| file | change |
|------|--------|
| `deploy/hermes/agent-memory-pre.sh` | R1–R4: the fixture match, the removed length rule, the skip ledger, corrected comments |
| `specs/checks/22-hermes-background-prompt.txt` | the captured real prompt (fixture, orchestrator-owned) |
| `specs/checks/22-hook-skip-rules.sh` | the cases above (new) |

## Guardrails

- **G1** — do not edit this spec or the fixture; if the real prompt cannot be captured, **stop and report** rather
  than inventing a plausible one.
- **G2** — do not commit, push, deploy, restart a service, or write to live data.
- **G3** — do not weaken, skip or delete a test; spec-15's checks are a guard and must keep passing.
- **G4** — do not change `ITEM_CHARS`, `GRAPH_CHARS`, the kill switch, or the fail-open behaviour (N1).
- **G5** — **refresh the hook's allowlist record after editing it** (register C118: an edited hook is silently
  skipped while the recorded approval mtime is stale, and `hermes hooks doctor` still reports it allowlisted).
  Verify in a **new session** from the firing ledger.

## Error handling expectations

- An unreadable or missing fixture must make the hook **inject** (fail-open), never skip everything.
- The ledger write stays best-effort and must not change the hook's exit path.

## Rollback

Restore `~/.hermes/hooks/agent-memory-pre.sh` from the backup and refresh the allowlist. The repo copy at
`deploy/hermes/agent-memory-pre.sh` reverts with the commit; no data or service change is involved.
