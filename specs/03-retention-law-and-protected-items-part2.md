# amem — spec-03: Retention law and protected items (part 2/3)
#: depends=- status=pending block=-

**Part 2 — the retention law.** Replaces the single global half-life with a
per-kind ladder, and stops query-time decay from erasing old-but-true memories.

- **Project**: `/projects/amem`
- **Conventions, baselines, guardrails, falsification rule**: `specs/03-retention-law-and-protected-items-SHARED.md` — read it first; this file does not restate it.
- **Status**: SPECIFIED
- **Depends-On**: part 1 (`pinned` + `memories_pinned_skipped` must exist)

---

## Verified Premises

Checked against the code on 2026-09-21.

- `crates/core/src/search.rs:77-82` — `temporal_decay_multiplier(timestamp,
  half_life_days) -> f64` is `0.5_f64.powf(age_days / half_life_days)`. It takes
  the half-life as a parameter; **the callers supply it**, which is what makes a
  per-kind ladder a caller-side change.
- `crates/core/src/consolidate.rs:1505-1515` — the call site passes
  `opts.half_life_days`.
- `crates/core/src/memory.rs:578-579` — the query-time call site:
  `let decay = temporal_decay_multiplier(item.metadata.timestamp, half_life_days);`
  then `let final_score = rrf_score * decay;`. `half_life_days` here comes from
  the search options, not from the item.
- `crates/core/src/consolidate.rs:139-141` — defaults `half_life_days: 29.5`,
  `decay_floor: 0.05`.
- `crates/core/src/types.rs:148,157` — `TYPE_TAG_PREFIX = "type:"` and
  `pub fn type_tag(t: &str) -> String`.
- `crates/core/src/consolidate.rs` — `infer_type` defines the vocabulary that
  `type:` values can take: `finding, paper, spec, benchmark, incident, ops,
  decision, insight, review, experiment, fix, task, architecture, research, rule,
  validation, strategy, note, doc` (canonicalised to singular, `specs→spec`,
  `rules→rule`). **Unknown or absent `type:` values are the common case** and
  must be handled by the default arm.
- `crates/core/src/types.rs:32-41` — `MemoryScope` is
  `Topic(String) | Global | Shared(Vec<String>)`.

Measured behaviour of the current law (arithmetic on the constants above, not
observed ages): archived at 59 days at importance 0.2, 98 days at 0.5, 127 days
at 1.0; query multiplier 0.0146 at 180 days.

---

## Overview

Two defects, one law:

1. **One half-life for everything.** A `type:rule` and a `type:activity` row
   decay identically. A rule is true for years; an activity row is interesting
   for days.
2. **The same multiplier destroys retrieval ranking.** At 180 days an item's RRF
   score is multiplied by 0.0146 — so a correct, still-true memory is effectively
   unfindable long before it is archived. Storage forgets slowly; retrieval
   forgets immediately.

This part makes the half-life a function of the item (`H_kind`) at both call
sites, and adds a **floor** to the query-time decay so recency wins ties without
erasing.

**What this part deliberately does NOT do**: it does not read usage counters
(part 3 / a later spec owns the `USAGE` table — the clock is still
`metadata.timestamp`), does not change `archive_grace_days` (part 3), does not
touch `pinned` (part 1), and does not change the recurrence re-scoring pass.

---

## Requirements

- **R1**: a pure function
  `pub fn half_life_for(item: &MemoryItem, default_half_life: f64) -> f64` in
  `crates/core/src/search.rs` (beside `temporal_decay_multiplier`) returning the
  ladder value for the item's kind, falling back to `default_half_life` when no
  `type:` tag is present or the value is not in the ladder.
- **R2**: the ladder, keyed on the `type:` tag value (the first tag starting with
  `TYPE_TAG_PREFIX`, prefix stripped):

  | `type:` value | half-life (days) |
  |---|---|
  | `rule`, `decision`, `architecture`, `spec`, `strategy` | 365.0 |
  | `synthesis`, `summary` | 180.0 |
  | `finding`, `insight`, `research`, `review`, `paper`, `doc`, `experiment` | 90.0 |
  | `fix`, `incident`, `task`, `validation`, `benchmark`, `ops` | 45.0 |
  | `activity`, `note` | 14.0 |
  | *(no `type:` tag, or unknown value)* | `default_half_life` (unchanged) |

- **R3**: `MemoryScope::Global` items get their ladder value **doubled** (they
  were deliberately promoted); `Topic` and `Shared` do not.
- **R4**: the archival call site (`crates/core/src/consolidate.rs`, Step 3) uses
  `half_life_for(item, opts.half_life_days)` instead of `opts.half_life_days`.
- **R5**: the query-time call site (`crates/core/src/memory.rs:578`) uses the
  same `half_life_for`, and applies a **floor** so decay can never erase a
  result: `decay = floor + (1.0 - floor) * temporal_decay_multiplier(ts, h)`,
  where `floor` is `0.3` for the rule tier (`rule`, `decision`, `architecture`,
  `spec`, `strategy`) and `0.1` otherwise.
- **R6**: with no `type:` tag anywhere, R4 and R5 produce **exactly the previous
  numbers** (this is the control — an untagged corpus must behave as before).

### Non-Functional

- **N1**: no new dependency. **N2**: `half_life_for` is pure and O(1). **N3**:
  no LLM calls. **N4**: `temporal_decay_multiplier` itself is unchanged — its
  existing tests must keep passing.

---

## Architecture

```
search.rs
  pub fn half_life_for(item, default) -> f64      <- R1/R2/R3, pure
      kind = first tag with prefix "type:", stripped
      h    = ladder.get(kind).unwrap_or(default)
      if item.scope is Global { h * 2.0 } else { h }

consolidate.rs Step 3                              <- R4
  h = half_life_for(item, opts.half_life_days)
  decayed = importance * temporal_decay_multiplier(item.metadata.timestamp, h)

memory.rs query-time ranking                       <- R5
  h = half_life_for(item, half_life_days)
  decay = floor(kind) + (1 - floor(kind)) * temporal_decay_multiplier(ts, h)
  final_score = rrf_score * decay
```

**Key decision — the ladder lives in `search.rs`, not in the consolidate
options.** Both call sites need it, and only one of them is consolidation. A
function beside `temporal_decay_multiplier` is reachable from both without
threading a new field through `ConsolidateOptions` and the search options.

**Key decision — a floor on the query-time decay, not on the archive decay.**
Archiving is meant to eventually happen; retrieval is not meant to go blind. The
floor is asymmetric on purpose: rules keep 30% of their score forever, everything
else 10%. Rejected alternative: removing query-time decay entirely — that
discards the recency prior, which is genuinely useful for ranking.

**Key decision — unknown `type:` falls back to the current default, not to a
guess.** Most items have no type tag (`infer_types` is a backfill, not a gate).
A guessed kind would silently change the lifetime of hundreds of items. The
default arm keeps them exactly as they are today.

---

## TDD Contract

| id | test | given | expects |
|----|------|-------|---------|
| R1/R2 | `half_life_follows_the_type_ladder` | items tagged `type:rule`, `type:activity`, `type:finding` | 365.0, 14.0, 90.0 |
| R2 | `unknown_and_absent_types_keep_the_default` | an untagged item and one tagged `type:banana`, default 29.5 | both 29.5 |
| R3 | `global_scope_doubles_the_half_life` | same `type:finding`, one `Topic` one `Global` | 90.0 and 180.0 |
| R5 | `query_decay_has_a_floor` | a 400-day-old `type:rule` | decay ≥ 0.3, and score > 0 |
| R5 | `query_decay_floor_is_lower_for_other_kinds` | a 400-day-old `type:activity` | decay ≥ 0.1 and < 0.3 |
| R6 | `an_untagged_corpus_decays_exactly_as_before` | a 60-day-old untagged item, importance 0.5, default 29.5 | archived exactly when `0.5 * 0.5^(60/29.5) < 0.05` says so — same verdict as HEAD |

**R6 is the control and is NOT optional**: it fails if the ladder accidentally
applies a non-default half-life to untagged items, which is the change that would
silently re-time the whole existing store. **R5's two rows are the acceptance
pair**: one floor alone passes with a single hardcoded value, the pair proves the
tier distinction.

---

## Exit Criteria

All commands are run from `/projects/amem`.

- [ ] `cargo test --quiet --all-features half_life_follows_the_type_ladder 2>&1 | grep -qE "^test result: ok\. [1-9]"`
- [ ] `cargo test --quiet --all-features unknown_and_absent_types_keep_the_default 2>&1 | grep -qE "^test result: ok\. [1-9]"`
- [ ] `cargo test --quiet --all-features global_scope_doubles_the_half_life 2>&1 | grep -qE "^test result: ok\. [1-9]"`
- [ ] `cargo test --quiet --all-features query_decay_has_a_floor 2>&1 | grep -qE "^test result: ok\. [1-9]"`
- [ ] `cargo test --quiet --all-features an_untagged_corpus_decays_exactly_as_before 2>&1 | grep -qE "^test result: ok\. [1-9]"` — R6 control
- [ ] `grep -q "pub fn half_life_for" crates/core/src/search.rs` — R1
- [ ] `grep -q "half_life_for" crates/core/src/consolidate.rs` — R4 wired at the archive site
- [ ] `grep -q "half_life_for" crates/core/src/memory.rs` — R5 wired at the query site
- [ ] `cargo test --quiet --all-features -p agent-memory-core --lib test_temporal_decay_half_life 2>&1 | grep -qE "^test result: ok\. [1-9]"` — N4: the primitive's own test still passes. **The `-p` and `--lib` are required** (a bare name filter selects no binary that contains it and the non-vacuity guard reports a false FAIL); the test is named `test_temporal_decay_half_life`, not after the function it exercises.
- [ ] `cargo test --quiet --all-features 2>&1 | grep -cE "^test result: (ok|FAILED)" | awk '$1 >= 20 {exit 0} {exit 1}'`
- [ ] `cargo clippy --workspace --all-targets 2>&1 | grep -cE "^warning|^error" | awk '$1 <= 29 {exit 0} {exit 1}'`
- [ ] `cargo fmt --all -- --check 2>&1 | grep -c "^Diff in" | awk '$1 <= 169 {exit 0} {exit 1}'`
- [ ] `git diff --quiet -- specs/` — no spec edited (G1)

**Prose criteria** (SHARED §4): paste the raw failing output of
`an_untagged_corpus_decays_exactly_as_before` with the ladder wired in BEFORE the
default arm is honoured (i.e. revert the fallback so unknown types get a ladder
value), and the passing run after. Show, as a number, that an untagged item's
archival verdict is unchanged from HEAD.

---

## Files to Modify

| File | Change |
|------|--------|
| `crates/core/src/search.rs` | add `half_life_for` (R1–R3) + its tests |
| `crates/core/src/consolidate.rs` | use it at the Step 3 call site (R4) |
| `crates/core/src/memory.rs` | use it at the query site + the floor (R5) |

**Not modified**: `crates/core/src/types.rs`, `crates/core/src/store/*`,
`crates/server/*`, `deploy/cron/*` (part 3), `specs/`, `HANDOFF.md`.
