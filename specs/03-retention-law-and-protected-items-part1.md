# amem — spec-03: Retention law and protected items (part 1/3)
#: depends=- status=pending block=-

**Part 1 — protection + observability.** Adds a `pinned` tag convention and one
report counter. **Changes NO archive decision for unpinned items.**

- **Project**: `/projects/amem`
- **Conventions, baselines, guardrails, falsification rule**: `specs/03-retention-law-and-protected-items-SHARED.md` — read it first; this file does not restate it.
- **Status**: SPECIFIED
- **Depends-On**: none

---

## Verified Premises

Checked against the code on 2026-09-21.

- `crates/core/src/consolidate.rs:1505-1515` — Step 3 loops `resolved.values()`
  and archives when
  `item.metadata.importance as f64 * temporal_decay_multiplier(item.metadata.timestamp, opts.half_life_days) < opts.decay_floor`.
  `item.metadata.tags` is in scope there.
- `crates/core/src/consolidate.rs` — `ConsolidationReport` has
  `memories_archived`, `memories_hard_deleted`, `memories_rescored`,
  `memories_typed`. It has **no** counter for archive candidates that were spared.
- `crates/server/tests/consolidate_report_wire.rs` — asserts the **sorted key
  sets** of `ConsolidationReport` and `ConsolidationReportDto` are equal (with an
  `INTENTIONALLY_DROPPED` allowlist). Adding a core field WITHOUT the DTO field
  fails this test. Do not weaken it.
- Grepped `pinned` in `crates/`: only unrelated doc comments
  (`store/schema.rs:58`, `vector/qdrant_backend.rs:20`). No pin concept exists.

---

## Overview

Some memories must never expire on a timer: the workspace's hard constraints
(never-import rules, destructive-command bans, the knowledge-preservation rule).
Today they decay like everything else. This part adds the escape hatch and makes
its use visible.

Two things, nothing else: a tag means "do not archive by age", and the report
says how many archive candidates were spared. Without the counter, protection is
unobservable — an operator cannot distinguish "nothing needed pinning" from
"pinning is broken".

---

## Requirements

- **R1**: an item whose `metadata.tags` contains the exact string `pinned` is NOT
  archived by the Step 3 decay rule, whatever its decayed importance is.
- **R2**: an item that is not pinned archives exactly as before — same
  comparison, same set. (This is the **control**: it fails if the check is
  written so that nothing archives.)
- **R3**: `ConsolidationReport` gains `pub memories_pinned_skipped: usize`,
  incremented once per archive candidate skipped because it is pinned. `0` when
  nothing was spared.
- **R4**: `ConsolidationReportDto` gains the same field, mapped from the core
  report, so the key-set parity test still passes.
- **R5**: the tag is matched **exactly** — `tags.contains(&"pinned".to_string())`
  or equivalent. `type:pinned` and `"pinned "` (trailing space) do NOT pin.
- **R6**: a tag convention only. No new struct field, no new table, no change to
  `Metadata` (G7).

### Non-Functional

- **N1**: no new dependency (G8). **N2**: no LLM calls added. **N3**: the suite
  and the parity test keep passing.

---

## Architecture

```
Step 3 (decay-based archival)            [crates/core/src/consolidate.rs]
  for item in resolved.values():
      decayed = importance * temporal_decay_multiplier(timestamp, half_life)
      if decayed < decay_floor:
          if item.metadata.tags.contains("pinned") {      <- R1 new
              report.memories_pinned_skipped += 1         <- R3 new
              continue
          }
          archive_item(key); vector.remove(key)
          report.memories_archived += 1
```

**Key decision — a tag, not a schema field.** Adding `pinned: bool` to `Metadata`
would invalidate every serialised row (G7). A `PINNED` redb table would avoid
that but creates a second source of truth and a lookup per candidate; the tag is
read from data already in hand. Rejected options recorded so they are not
re-proposed.

**Key decision — count the skips, not the pins.** The counter increments at the
`continue` (an item that WOULD have been archived), not during a scan. A pinned
item far from the floor is not an event; a pinned item that would have been
archived is exactly the event an operator needs.

---

## TDD Contract

| id | test | given | expects |
|----|------|-------|---------|
| R1 | `a_pinned_item_is_not_archived` | item, importance 0.01, timestamp 300 days old, tags `["pinned"]` | `memories_archived == 0`, `memories_pinned_skipped == 1`, item still retrievable |
| R2 | `an_unpinned_item_archives_exactly_as_before` | **the same item without the tag** | `memories_archived == 1`, `memories_pinned_skipped == 0`, item gone |
| R5 | `pin_matching_is_exact` | three items tagged `type:pinned`, `"pinned "`, and `pinned` | only the third increments `memories_pinned_skipped` |
| R3 | `pin_skip_counter_is_zero_without_candidates` | corpus with no archive candidates | `memories_pinned_skipped == 0` |
| R4 | `rest_dto_mirrors_every_core_report_counter` (EXISTING) | default report vs DTO | key sets equal |

**R1 is the acceptance test; R2 is its control and is NOT optional.** An
implementation that never archives anything satisfies R1 and fails R2. An
implementation matching the tag by prefix satisfies R1 and R2 and fails R5.

Use the store-and-read helpers the neighbouring tests in `crates/core/tests/`
already use; do not hand-build `Metadata` values if a helper exists.

---

## Exit Criteria

All commands are run from `/projects/amem`.

- [ ] `cargo test --quiet --all-features -p agent-memory-core --test integration_consolidate a_pinned_item_is_not_archived 2>&1 | grep -qE "^test result: ok\. [1-9]"` — R1, non-vacuous
- [ ] `cargo test --quiet --all-features -p agent-memory-core --test integration_consolidate an_unpinned_item_archives_exactly_as_before 2>&1 | grep -qE "^test result: ok\. [1-9]"` — R2 control, non-vacuous
- [ ] `cargo test --quiet --all-features -p agent-memory-core --test integration_consolidate pin_matching_is_exact 2>&1 | grep -qE "^test result: ok\. [1-9]"` — R5, non-vacuous
- [ ] `cargo test --quiet --all-features -p agent-memory-server --test consolidate_report_wire 2>&1 | grep -qE "^test result: ok\. [1-9]"` — R4 parity still passes. **The `-p` and `--test` are required**: without them the filter matches 0 tests (the binary is not selected) and the non-vacuity guard reports a false FAIL. Verified: this exact command exits 0 now.
- [ ] `grep -q "memories_pinned_skipped" crates/core/src/consolidate.rs` — R3 core field
- [ ] `grep -q "memories_pinned_skipped" crates/server/src/routes/consolidate.rs` — R4 wire field
- [ ] `grep -q '"pinned"' crates/core/src/consolidate.rs` — R1 tag literal present
- [ ] `cargo test --quiet --all-features 2>&1 | grep -cE "^test result: (ok|FAILED)" | awk '$1 >= 20 {exit 0} {exit 1}'` — suite still runs (N3)
- [ ] `cargo clippy --workspace --all-targets 2>&1 | grep -cE "^warning|^error" | awk '$1 <= 29 {exit 0} {exit 1}'` — clippy at baseline
- [ ] `cargo fmt --all -- --check 2>&1 | grep -c "^Diff in" | awk '$1 <= 169 {exit 0} {exit 1}'` — fmt at baseline
- [ ] `git diff --quiet -- specs/` — no spec edited (G1)

**Prose criteria** (SHARED §4): paste the raw failing output of
`a_pinned_item_is_not_archived` and of `an_unpinned_item_archives_exactly_as_before`
with the `pinned` check reverted, then the passing runs with it restored. State
plainly whether the archived set changed for unpinned items.

---

## Files to Modify

| File | Change |
|------|--------|
| `crates/core/src/consolidate.rs` | honour `pinned` in Step 3; add `memories_pinned_skipped` to the report; add the four tests |
| `crates/server/src/routes/consolidate.rs` | add + map `memories_pinned_skipped` (R4) |

**Not modified**: `crates/core/src/search.rs`, `crates/core/src/types.rs`,
`crates/core/src/memory.rs`, `crates/core/src/store/*`, `deploy/cron/*`
(part 3 owns the grace change), `specs/`, `HANDOFF.md`.
