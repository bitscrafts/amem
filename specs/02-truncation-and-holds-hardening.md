# amem — spec-02: truncation recovery, holds inbox hardening, counter parity
#: depends=- status=pending block=-

- **Project**: `/projects/amem`
- **Priority**: fixes a knowledge-loss regression introduced by commit `e8c42d4`
  (a truncated merge can overwrite a live item) plus the review's ranked defects.
- **Status**: SPECIFIED — not yet dispatched · *(lifecycle: SPECIFIED → IN PROGRESS
  on dispatch → IMPLEMENTED — awaiting review → DONE after the orchestrator
  commits and updates HANDOFF.md)*
- **Source**: Opus review of `e8c42d4` (session `a3981d76-f849-4ae0-8360-8fc1164a63ed`),
  findings 1–13, stored at `/tmp/amem-opus-followup.log`
- **Depends-On**: none

---

## Verified Premises

- `crates/core/src/llm/mod.rs:531-581` — `complete_json` repairs a truncated body
  and, **if the retry fails, returns the repaired fragment** via
  `serde_json::from_str`. Confirmed by reading the code.
- `crates/core/src/llm/prompts.rs:71` — the merge schema emits `merged_content`
  **first**; `types.rs:250` — `MergedContent::from_json` requires only
  `merged_content` (`?` on that one field). So a fragment parses.
- `crates/core/src/consolidate.rs:440-448` — `apply_merge` writes
  `merged.merged_content` over the canonical item and replaces its tags with
  `merged.tags`. So a fragment applied through `synthesise_merge` overwrites
  live content with truncated text and empties the tag list.
- `crates/core/src/llm/prompts.rs:23-29` — the conflict schema emits
  `resolution_options` **before** `recommended_action`/`auto_resolvable`;
  `types.rs:338-339` requires both with `?`. So a fragment is rejected there.
- `crates/core/src/consolidate.rs:1370` — hold key is
  `fnv1a_hex(&format!("{}\0{}", plan.key_a, plan.key_b))` — **order-sensitive**.
- `crates/core/src/validate` → n/a; `crates/core/src/consolidate.rs:1123,1268,1452`
  — hold topic `amem-hold` is **not** excluded from any consolidation lane.
- `crates/core/src/consolidate.rs:1401` — hold item tags are
  `["conflict-hold", "pair:<key_a>"]` — no `type:` tag, so C36's
  `missing_type` lint fires on every hold item.
- `crates/server/src/routes/consolidate.rs` — the DTO has `plans_held_inbox`
  but **not** `conflict_candidates_overflow`; MCP (`tools.rs:722`) serialises the
  core report and therefore does expose it. Confirmed by reading both.
- `deploy/cron/amem-consolidate-cron.sh:136-157` — the summary field list has no
  `conflict_candidates_overflow`, and `:158` filters `if v is not None`, so a
  missing field vanishes silently from the line.
- `crates/core/tests/integration_inbox.rs:53-95` — both tests assert only zeros;
  they would pass with the feature deleted. Confirmed by reading.

---

## Overview

Commit `e8c42d4` added three things, and an opus review found that one of them
**introduced a knowledge-loss path**: the truncation-recovery fallback returns a
*repaired fragment*, and because the merge schema puts `merged_content` first
(and it is the only required field), a fragment parses as a valid
`MergedContent`. `apply_merge` then overwrites the canonical item's content with
cut-off text, replaces its tags with `[]` (dropping the `type:` tag C36 just
added) and archives the other item. Before `e8c42d4` this path was counted as
`merge_synthesis_failed`; now it is silent, unrecoverable loss, contradicting
`docs/ops/KNOWLEDGE-PRESERVATION.md`.

The same review found the holds inbox is only half-built: its documented
idempotency does not hold (order-sensitive key), it feeds itself back into
consolidation (lint noise, self-pairing, silent decay before review), and its
tests assert nothing that the feature produces. Plus one counter never reached
the wire, so the cron line cannot report it.

This spec closes all three, in that order of severity.

---

## Requirements

### Functional

- **R1 (no salvage for merges)**: `complete_json` must NOT return a repaired
  fragment as a successful result. Recovery is by retry only; if the retry also
  fails, return `None`. A truncated `merged_content` must never reach
  `apply_merge`.
- **R2 (retry only on real truncation)**: the retry must fire when the body
  looks structurally truncated (open container), and must NOT fire for a
  well-formed prose answer that simply contains no JSON (that case returns
  `None` immediately, with no second call).
- **R3 (retry text repaired too)**: if the retry response is also truncated, its
  structure is repaired and accepted **only if it parses**; the first
  response's fragment is never used.
- **R4 (order-independent hold key)**: the hold key must be identical for
  `(a,b)` and `(b,a)`, so a re-run over the same pair overwrites rather than
  duplicating.
- **R5 (holds are tagged and excluded)**: hold items carry a `type:` tag, and
  topic `amem-hold` is excluded from every consolidation lane (duplicate merge,
  cosine merge, conflict scan, re-scoring, decay/archival, lint).
- **R6 (counter on the wire)**: `conflict_candidates_overflow` appears in the
  REST DTO and in the cron summary line.
- **R7 (tests that can fail)**: the holds-inbox tests must assert on observable
  effects of the feature (an item is created with the expected key/content/tags;
  a second run does not duplicate it), not merely that counters are zero.

### Non-Functional

- **N1**: existing behaviour that must not change — a **complete, parseable**
  response is returned unchanged and costs exactly ONE call; the conflict
  validator's failure classification (`CallFailed` vs `Unparseable`) is intact.
- **N2**: no new runtime dependencies (no hash crate for R4 — use the existing
  local helper).
- **N3**: the quality gate stays green; the test count may only go up.

---

## Architecture

```mermaid
flowchart TD
    A["complete_json"] --> B{"parseable?"}
    B -->|yes| C["return value (1 call)"]
    B -->|no| D{"structurally truncated?"}
    D -->|no| E["return None (1 call)"]
    D -->|yes| F["retry once, 2x budget"]
    F --> G{"retry parseable?"}
    G -->|yes| C
    G -->|no| H{"retry repairable AND parses?"}
    H -->|yes| C
    H -->|no| E2["return None - never the first fragment"]
```

**Key decision — recovery by retry, never by salvage.** The alternative
(returning the repaired fragment so "fields emitted before the cut survive") was
implemented in `e8c42d4` and rejected here: it is provably harmful for the merge
caller (overwrites live content with truncated text, empties tags) and provably
useless for the conflict caller (required fields come last, so the fragment is
rejected anyway). Rejected option: keep salvage but gate it per-caller with a
`complete_json_lenient`. Rejected because it leaves two JSON paths to maintain
and the lenient one has exactly one call site, where the correct behaviour is to
fail and let the counter record it.

**Key decision — `done_reason` is not read.** The review notes the trigger is
inferred from structure rather than `done_reason`, and suggests plumbing it
through. Rejected here as out of scope: `complete()` returns only the text, and
threading a richer return type through both dialects is a larger refactor than
the defect warrants. Structural detection (open container) is a sufficient
signal; R2 additionally prevents the false positive the review worried about.

**What this spec is not**: it does not change `MAX_CANDIDATES`, does not make
the cosine lane deterministic (review item 9), does not add read-side counters,
and does not touch the lexical/cosine merge logic itself.

---

## TDD Contract

| id | test | given | expects |
|----|------|-------|---------|
| R1 | `salvage_is_never_returned_as_a_result` | a body cut mid-`merged_content`, retry stub failures | `complete_json` returns `None`, not a fragment |
| R2 | `prose_without_json_does_not_trigger_a_retry` | `"I cannot answer that."` | `None`; exactly one call made |
| R4 | `hold_key_is_order_independent` | `("a","b")` and `("b","a")` | identical 16-hex digest |
| R5 | `hold_items_carry_a_type_tag` | one refused plan | item tags contain a `type:` prefix and both `pair:` keys |
| R5 | `hold_topic_is_excluded_from_the_corpus` | one live item + one `amem-hold` item | `lint_issues` does not include the hold key; hold key absent from report candidates |
| R6 | `overflow_counter_is_on_the_wire` | a serialised `ConsolidationReportDto` | the key `conflict_candidates_overflow` is present |
| R7 | `a_refused_plan_creates_exactly_one_hold_item` | a mock enhancer returning `archive_a, auto_resolvable=true` | exactly one `amem-hold/*` item exists, with the plan's pair in its content; a second run leaves the count at one |

**R7 is the acceptance test.** The plausible implementation creates the item but
computes the key from `HashMap` iteration order, so the second run writes a
*second* item — the test must run the consolidation twice and assert the count is
still one. **R1 is the second acceptance test**: the plausible implementation
keeps the salvage return and only fixes the merge caller, leaving the fragment
reachable from any future caller; the test must assert `None` at the
`complete_json` boundary.

---

## Exit Criteria

- [ ] `cargo test --quiet --all-features 2>&1 | grep -qE "^test result: ok\. [1-9][0-9]* passed"` — the suite runs and passes (N3)
- [ ] `cargo test --quiet --all-features salvage_is_never_returned_as_a_result 2>&1 | grep -qE "^test result: ok\. [1-9]"` — R1 test exists and passes (non-zero count, so it cannot pass vacuously)
- [ ] `cargo test --quiet --all-features a_refused_plan_creates_exactly_one_hold_item 2>&1 | grep -qE "^test result: ok\. [1-9]"` — R7 acceptance test exists and passes
- [ ] `cargo test --quiet --all-features hold_key_is_order_independent 2>&1 | grep -qE "^test result: ok\. [1-9]"` — R4
- [ ] `cargo clippy --workspace --all-targets 2>&1 | grep -cE "^warning|^error" | awk '$1 <= 29 {exit 0} {exit 1}'` — clippy stays at or below the 29-finding baseline
- [ ] `cargo fmt --all -- --check 2>&1 | grep -c "^Diff in" | awk '$1 <= 169 {exit 0} {exit 1}'` — fmt does not regress past the 169 baseline
- [ ] `grep -q conflict_candidates_overflow crates/server/src/routes/consolidate.rs` — R6 DTO field present
- [ ] `grep -q lane_overflow deploy/cron/amem-consolidate-cron.sh` — R6 cron field present
- [ ] `! grep -q "serde_json::from_str::<serde_json::Value>(&repaired)" crates/core/src/llm/mod.rs` — R1: no fragment is returned as a result from the first attempt
- [ ] `git diff --quiet -- specs/` — the spec is untouched (G1)

**Prose criteria**:

1. Test counts pasted raw, one line per binary, **unsummed**.
2. For R1, paste the failing run of the acceptance test against the
   pre-change tree (it must fail), then the passing run.

---

## Guardrails

- **G1 — do NOT edit this spec.** If it is wrong, STOP and report it.
- **G2 — do NOT commit.** Leave work in the working tree.
- **G3 — do NOT weaken, skip or delete an existing test.**
- **G4 — do NOT regenerate a pinned fixture.**
- **G5 — no hardcoded absolute paths.** Test artefacts under `crates/core/_tmp/` via `test_support::tmp_workspace`.
- **G6 — report raw output, never summed totals.**
- **G7 — do NOT change `MAX_CANDIDATES`, the merge thresholds, or the decay constants.**

### Error handling expectations

- A failed retry must return `None`, never a fragment and never an `Err` for a
  transport failure (the enhancer counts `None` as `unparseable`, `Err` as
  `call_failures`; both are recorded).
- A hold-item store failure must NOT abort the run: count nothing for it and
  continue (the existing behaviour), but R7's test asserts the success path.
- The retry must not double-count: it is one extra call, and the enhancer's
  `calls` counter is not changed by this spec (the review's item 3 is out of
  scope and recorded in the register instead).

---

## Files to Modify

| File | Change |
|------|--------|
| `crates/core/src/llm/mod.rs` | remove the fragment fallback; retry only on structural truncation; repair+parse the retry's text (R1, R2, R3) |
| `crates/core/src/consolidate.rs` | order-independent hold key helper; `type:` tag + both `pair:` keys on hold items; exclude `amem-hold` from the corpus snapshot (R4, R5) |
| `crates/server/src/routes/consolidate.rs` | add `conflict_candidates_overflow` to the DTO (R6) |
| `deploy/cron/amem-consolidate-cron.sh` | add `lane_overflow` to the summary fields (R6) |
| `crates/core/tests/integration_infer_types.rs` | add the R4/R5 unit+integration cases |
| `crates/core/tests/integration_inbox.rs` | replace the two zero-assertion tests with the R7 acceptance test |

**Not modified**: `crates/core/src/conflict.rs`, `crates/core/src/llm/prompts.rs`,
`crates/core/src/store/*`, `specs/`, the register, `HANDOFF.md`.
