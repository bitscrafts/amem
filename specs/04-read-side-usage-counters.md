# amem — spec-04: read-side usage counters (USAGE table)
#: depends=- status=pending block=-

- **Project**: `/projects/amem`
- **Priority**: importance currently encodes "how loud was this when written" plus
  machine recurrence. **Nothing records whether a memory was ever USED**, so
  every ranking decision is a guess and decay can only use age. This is the
  prerequisite the memory-design review names for principled decay AND for free
  evaluation labels.
- **Status**: SPECIFIED — not yet dispatched · *(lifecycle: SPECIFIED → IN
  PROGRESS on dispatch → IMPLEMENTED — awaiting review → DONE after the
  orchestrator commits and updates HANDOFF.md)*
- **Source**: opus memory-design review stage 3 (`docs/04-development/2026-09-21-opus-memory-design-review.txt`), register C39
- **Depends-On**: none
- **Why now (opus's argument, adopted)**: it is the only unbuilt stage whose
  value is a function of **calendar time** — every week without it is retrieval
  evidence that can never be backfilled. A harness can be built against a frozen
  snapshot later and lose nothing; this cannot.
- **Scope discipline**: `surfaced` + `read` + `last_*` ONLY. The `acted`
  feedback route is explicitly **stage 3b** (see "Deliberately not in this
  part") — ship the write path, prove it quiet, then add feedback.

---

## Verified Premises

Every claim below was checked by reading the code on 2026-09-22 at `f9edc50`
before writing this spec.

- `crates/core/src/store/schema.rs:19-76` — tables are declared as
  `pub const NAME: TableDefinition<&str, &[u8]> = TableDefinition::new("name")`;
  `ITEMS`, `VECTORS`, `PENDING_VECTORS`, `ARCHIVE`, `META` are `TableDefinition`,
  and `TOPIC_INDEX`, `SHARED_INDEX`, `TAG_INDEX` are `MultimapTableDefinition`.
  A new table follows the same shape; **no migration is needed** — redb creates
  a missing table on first open.
- `crates/core/src/store/redb_store.rs:203` — `store_item` serialises the whole
  `MemoryItem` with `bincode::serialize(item)` and `:189` deserialises it. Bincode
  is **not** schema-evolving, so adding a field to `Metadata` would invalidate
  every existing row. This is why usage state lives in its own table.
- ~~`crates/core/src/memory.rs:490` — `retrieve_semantic` is the single ranking
  site … all four public read methods delegate to it.~~ **PREMISE CORRECTED
  2026-09-22 during implementation.** Only `retrieve_related` (`:607`) and
  `search_with_type` (`:851`) delegate to `retrieve_semantic`.
  `retrieve_for_topic` (`:446`) and `retrieve_by_tag` (`:462`) each do their own
  sort + `truncate(limit)` and never call it. Instrumenting `retrieve_semantic`
  alone would therefore have missed the two most-used read paths entirely.
  **Counting sites (all four verified by reading each body):**
  `retrieve_semantic` (own truncate), `retrieve_for_topic` (own),
  `retrieve_by_tag` (own), `get_item` — plus `retrieve_related` and
  `search_with_type`, which are covered transitively via `retrieve_semantic`.
  Lesson: the function NAME suggested a shared funnel; only reading each body
  showed otherwise.
- `crates/core/src/memory.rs:638` — `get_item` is the direct-read path.
- `crates/core/src/memory.rs` — `COMMIT_BATCH_SIZE = 64`,
  `COMMIT_WINDOW = 500 ms`; the background commit task is woken by
  `commit_notify` and snapshots the concept graph after each commit. It is the
  existing batching mechanism to piggyback on.
- `crates/core/src/memory.rs` — internal passes (`consolidate`, lint, merge)
  go through `RedbStore` directly, **not** through `AgentMemory`'s read methods.
  Keeping it that way is what stops internal reads from inflating usage.
- `crates/core/src/consolidate.rs:1505-1515` — the archive decision uses
  `item.metadata.timestamp` (age since last WRITE). `last_touched` does not exist
  yet; this spec **records** the signal but does not consume it (that is the
  follow-up, so this part cannot re-time the store).
- `crates/server/src/routes/consolidate.rs` + `crates/server/tests/consolidate_report_wire.rs`
  — the report surface is protected by a key-set parity test; any new report
  field must be added to the DTO too.

---

## Overview

The store knows what was written and when, and nothing about what was read. Two
consequences:

1. **Decay can only use age.** A fact read every week decays exactly like one
   never read, because `metadata.timestamp` is bumped only by writes.
2. **No change to ranking can be evaluated.** There is no signal to build a
   retrieval-quality metric from, and no way to tell whether this session's
   query-time floor helped or hurt.

This part adds the observation. It is deliberately **write-only**: it records
usage, exposes it, and changes **no** ranking, decay, or archive decision. A
reviewer must be able to verify "the only behavioural change is that reads are
counted" — see R7, which is the guard for exactly that.

---

## Requirements

### Functional

- **R1**: a new redb table `USAGE: TableDefinition<&str, &[u8]>` in
  `crates/core/src/store/schema.rs`, keyed by item key, value bincode-serialised.
- **R2**: a `UsageRecord` struct (in `crates/core/src/types.rs`) with fields
  `surfaced: u32`, `read: u32`, `last_surfaced: Option<i64>`, `last_read: Option<i64>`
  (Unix seconds, UTC), `day_bucket: u16`, `day_increments: u8`. It derives
  `Debug, Clone, PartialEq, Serialize, Deserialize` and has a `Default` impl that
  is all-zero/None.
- **R3 (surfaced)**: every item **returned** by `retrieve_semantic` after
  `truncate(k)` increments that item's `surfaced` by 1 and sets
  `last_surfaced`. Items ranked below the cut are NOT counted — they were not
  shown to anyone.
- **R4 (read)**: `get_item(key)` returning `Some` increments `read` by 1 and sets
  `last_read`.
- **R5 (anti-gaming cap)**: at most **3** increments per item per calendar day
  (UTC) across both counters, using `day_bucket` = days-since-epoch and
  `day_increments`. A new day resets `day_increments` to 0. This bounds a retry
  loop or a hot query repeating the same top-k.
- **R6 (batched, zero query latency)**: increments accumulate in memory and are
  flushed to `USAGE` by the existing background commit task (same trigger as the
  tantivy commit), plus unconditionally on `flush()` and `Drop`. The query path
  must not perform a store write.
- **R7 (write-only — the control)**: no existing behaviour changes. In
  particular `retrieve_semantic`'s **ordering and membership are identical**, the
  archive decision is unchanged, importance is unchanged, and
  `ConsolidationReport` gains no field. A test asserts that a corpus's ranking
  output is byte-identical before and after usage is recorded.
- **R8 (exposure)**: a new read-only accessor
  `AgentMemory::usage_for(key) -> Result<Option<UsageRecord>>` so a client (and a
  test) can observe a record. The REST `GET /v1/memory/:topic/items/*key`
  response gains an optional `usage` object when a record exists.
- **R9 (internal reads do not count)**: passes that read through `RedbStore`
  (consolidation, lint, merge, type backfill) must not increment anything. A test
  runs a consolidation and asserts the counters are unchanged.

### Non-Functional

- **N1**: no new dependency. **N2**: no LLM calls. **N3**: no change to
  `Metadata` (bincode — see premises). **N4**: the suite, clippy ≤ 29 and
  fmt ≤ 169 baselines hold.
- **N5**: `USAGE` grows at most one row per item ever read or surfaced; a
  record is never written for an item that was neither.

---

## Architecture

```
read path                                   write path
────────────────────────────────────────    ──────────────────────────────────
retrieve_semantic()                    get_item()
  ... score, sort, truncate(k)            ...Some(item)...
  └─ for each surviving item:             └─ note_read(key)
       note_surfaced(key)                      │
            │                                  ▼
            └──────────────► Arc<Mutex<HashMap<String, UsageDelta>>>
                                                    │  day-capped at 3
                                                    ▼
                              background commit task (64 docs / 500 ms)
                              flush() / Drop
                                                    │
                                                    ▼
                                       redb USAGE table (bincode UsageRecord)
                                                    │
                                    usage_for(key) ─┴─> REST `usage` object
```

**Key decision — a separate table, not a `Metadata` field.** Adding
`retrieval_count: u32` to `Metadata` is the obvious design and it is wrong here:
items are bincode-serialised whole (`redb_store.rs:203`), so a new field makes
every existing row undeserialisable — a full-store migration for a counter.
Rejected option recorded so it is not re-proposed.

**Key decision — instrument `retrieve_semantic` only.** It is the single
truncation site, and the four public read methods delegate to it. Instrumenting
each public method separately would count the same retrieval several times as the
call nests, and would need four places kept in sync.

**Key decision — day-capped increments.** `day_increments` cap of 3 per item per
day makes the signal robust to the two obvious corruptions: an agent that calls
the same query in a loop, and a genuinely hot query whose top-k never changes.
A linear reward would let either dominate. The cap is per **item**, not per
query — an item that is genuinely useful across many different queries on the
same day still only counts 3, which under-counts; accepted deliberately, because
over-counting is the failure that corrupts ranking.

**Key decision — write-only in this part.** Recording usage while *also*
consuming it would make the effect of this change unmeasurable: a reviewer could
not tell whether a ranking shift came from the new counters or from a bug in
them. R7 pins the current behaviour so the consumption step is separately
reviewable and separately falsifiable.

---

## TDD Contract

| id | test | given | expects |
|----|------|-------|---------|
| R3 | `surfaced_counts_only_items_returned_by_the_cut` | 5 scored items, `k = 2`, retrieve | exactly the 2 returned keys have `surfaced == 1`; the other 3 have **no** record |
| R4 | `get_item_counts_a_read` | one stored item, `get_item` on it | `read == 1`, `last_read` set |
| R4 | `get_item_on_a_missing_key_records_nothing` | `get_item("nope")` | `Ok(None)` and no USAGE row |
| R5 | `increments_are_capped_per_item_per_day` | the same item surfaced 10 times in one day | `surfaced == 3` (the cap), not 10 |
| R5 | `the_cap_resets_on_a_new_day` | cap reached, then `day_bucket` advanced by 1 | the next increment is recorded |
| R6 | `increments_survive_a_flush` | note usage, `flush()` | a fresh read of `USAGE` shows the record |
| R7 | `ranking_is_identical_with_and_without_usage` | the same corpus and query, once with usage recording, once suppressed | **identical ordered key list** — the control |
| R9 | `internal_passes_do_not_count_as_reads` | store 2 items, run `consolidate`, retrieve nothing | both records are absent (or `read == 0`) |
| N5 | `no_record_is_written_for_untouched_items` | 3 stored, 1 surfaced | exactly 1 USAGE row exists |

**R7 is the acceptance test and the control.** It fails if usage recording
perturbs ranking — the one thing this part must not do. **R3 is the second
acceptance test**: a plausible implementation counts every scored item before the
cut, or counts in the loop that scores rather than after `truncate(k)`.

---

## Exit Criteria

All commands run from `/projects/amem`.

- [ ] `cargo test --quiet --all-features -p agent-memory-core --test integration_usage surfaced_counts_only_items_returned_by_the_cut 2>&1 | grep -qE "^test result: ok\. [1-9]"` — R3 acceptance, non-vacuous
- [ ] `cargo test --quiet --all-features -p agent-memory-core --test integration_usage ranking_is_identical_with_and_without_usage 2>&1 | grep -qE "^test result: ok\. [1-9]"` — R7 control (the write-only guarantee)
- [ ] `cargo test --quiet --all-features -p agent-memory-core --test integration_usage increments_are_capped_per_item_per_day 2>&1 | grep -qE "^test result: ok\. [1-9]"` — R5 cap
- [ ] `cargo test --quiet --all-features -p agent-memory-core --test integration_usage internal_passes_do_not_count_as_reads 2>&1 | grep -qE "^test result: ok\. [1-9]"` — R9
- [ ] `grep -q "USAGE" crates/core/src/store/schema.rs` — R1 table declared
- [ ] `grep -q "pub struct UsageRecord" crates/core/src/types.rs` — R2
- [ ] `grep -q "pub async fn usage_for" crates/core/src/memory.rs` — R8 accessor
- [ ] `grep -q "note_surfaced" crates/core/src/memory.rs` — R3 wired at the truncation site
- [ ] `! grep -q "retrieval_count" crates/core/src/types.rs` — N3: no `Metadata` field was added (a field there would be a bincode migration)
- [ ] `cargo test --quiet --all-features -p agent-memory-core --test integration_consolidate an_unpinned_item_archives_exactly_as_before 2>&1 | grep -qE "^test result: ok\. [1-9]"` — R7: the archive decision is untouched (existing control test still passes)
- [ ] `cargo test --quiet --all-features 2>&1 | grep -cE "^test result: (ok|FAILED)" | awk '$1 >= 20 {exit 0} {exit 1}'` — N4 suite runs
- [ ] `cargo clippy --workspace --all-targets 2>&1 | grep -cE "^warning|^error" | awk '$1 <= 29 {exit 0} {exit 1}'` — N4 clippy
- [ ] `cargo fmt --all -- --check 2>&1 | grep -c "^Diff in" | awk '$1 <= 169 {exit 0} {exit 1}'` — N4 fmt
- [ ] `git diff --quiet -- specs/` — spec untouched (G1)

**Prose criteria** (per the `spec-author` skill):

1. Paste the raw output of every command above, unsummed.
2. **Falsify R7**: make `note_surfaced` mutate the scored value (e.g. add the
   count to the final score), show `ranking_is_identical_with_and_without_usage`
   FAILING, then revert and show it passing. This proves the control detects
   perturbation.
3. **Falsify R3**: move the counting loop above `results.truncate(k)`, show the
   R3 test FAILING, then revert.
4. State explicitly whether any existing test needed changing; if one did, say
   which and why (a behaviour change in a write-only part is a red flag).

---

## Guardrails

- **G1 — do NOT edit this spec.** If a premise is wrong, STOP and report it.
- **G2 — do NOT commit.** Leave work in the working tree.
- **G3 — do NOT weaken, skip or delete an existing test.**
- **G4 — do NOT add a field to `Metadata`** (bincode: it invalidates every
  existing row). Usage state lives in its own table.
- **G5 — do NOT consume usage in any decision.** No ranking change, no decay
  change, no archive change, no importance change. Recording only.
- **G6 — do NOT touch `temporal_decay_multiplier`, `half_life_for`,
  `query_decay_floor`, the ladder values, or the archive grace.**
- **G7 — no new dependency.**
- **G8 — report raw output, never summed totals.**

### Error handling expectations

- A failed `USAGE` write must **not** fail the read that triggered it: the read
  returns its results and the flush error is logged. A counter is never worth
  failing a retrieval for.
- `usage_for` on an item with no record returns `Ok(None)`, not an error and not
  a fabricated zero record.
- A `day_bucket` in the future (clock skew) must not panic; treat it as a new day.

---

## Deliberately not in this part

- **`acted` / the feedback route** (`POST /v1/memory/:topic/feedback`) — stage 3b:
  ship after the write path is proven quiet. Adding a client-facing write now
  would mix "does the counter work" with "do clients call it".
- **Consuming `last_read` in decay** (`last_touched = max(timestamp, last_read)`)
  — the follow-up spec. R7 exists so that change is measurable on its own.
- **The measurement harness** (stage 4) — it needs a month of this data before it
  can use `read`/`surfaced`; it can be built meanwhile against the C39 doc.
- **`read/surfaced < 0.05` demotion** (opus's "noise the ranker likes" signal) —
  it is a ranking change and belongs with the consumption step, not here.

---

## Files to Modify

| File | Change |
|------|--------|
| `crates/core/src/store/schema.rs` | declare `USAGE` (R1) |
| `crates/core/src/types.rs` | `UsageRecord` + `Default` (R2) |
| `crates/core/src/store/redb_store.rs` | `read_usage` / `write_usage_batch` helpers |
| `crates/core/src/memory.rs` | the in-memory delta map, day-cap logic, `note_surfaced`/`note_read`, flush wiring, `usage_for` (R3–R6, R8) |
| `crates/server/src/routes/items.rs` | optional `usage` object on the item response (R8) |
| `crates/core/tests/integration_usage.rs` | the tests above |

**Not modified**: `crates/core/src/consolidate.rs` (G5 — no consumption),
`crates/core/src/search.rs` (G6), the cron script, `specs/`, `HANDOFF.md`.
