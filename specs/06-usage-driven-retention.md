# amem — spec-06: usage-driven retention (consume the `USAGE` counters)
#: depends=- status=pending block=-

- **Project**: `/projects/amem`
- **Priority**: spec-04 shipped read-side counters **write-only**; nothing consumes them. An item read daily decays exactly like one never opened since it was written — the inversion the memory-design review calls "the single biggest defect in the memory model, and it is currently deleting data".
- **Status**: SPECIFIED — not yet dispatched
- **Source**: `docs/04-development/2026-09-21-opus-memory-design-review.txt:38-46, 73-89`; register C39 stage 5; gap analysis 2026-09-23
- **Depends-On**: spec-04 (`c0e5ac5`) — `USAGE` table, `UsageRecord`, delta map, batched flush.
- **Scope**: consume what is **already recorded** (`surfaced`, `read`, `last_surfaced`, `last_read`) at the **two** decay sites. No new counter, no new `UsageRecord` field, no feedback route, no re-scoring pass.

---

## Verified Premises (read at HEAD `7a2fc2c`, 2026-09-23)

### Confirmed
- `search.rs` has no `usage` reference. `temporal_decay_multiplier(timestamp, half_life_days)` (`:77`) reads `Utc::now()` internally.
- Exactly two non-test call sites, both keyed on the WRITE timestamp:
  - `memory.rs:736-741` (ranking, `retrieve_semantic`): `decay = floor + (1-floor) * temporal_decay_multiplier(item.metadata.timestamp, half_life_for(item, 29.5))`; `final = rrf * decay`.
  - `consolidate.rs:1567-1572` (archival, Step 3): `importance * temporal_decay_multiplier(item.metadata.timestamp, half_life_for(item, opts.half_life_days)) < opts.decay_floor` → archive.
  - Asymmetry to preserve: **ranking applies `query_decay_floor`, archival does not.** Only the *inputs* are shared.
- `consolidate.rs` has no `usage` reference.
- `half_life_for` (`search.rs:103-131`): rule|decision|architecture|spec|strategy 365; synthesis|summary 180; finding|insight|research|review|paper|doc|experiment 90; fix|incident|task|validation|benchmark|ops|op 45; activity|note 14; longest kind wins; Global doubles a **known** kind only; unknown/absent → caller default (29.5), undoubled.
- `query_decay_floor` (`search.rs:144-158`): 0.3 durable kinds, 0.1 otherwise.
- USAGE plumbing: `schema.rs:89` `USAGE`; `redb_store.rs:531` `read_usage` (one read txn **per key**); `:544` `write_usage_batch`; `memory.rs:241` delta map; `:524/:535` `note_surfaced`/`note_read`; `:551` `usage_for`; `:1233` `flush_usage_deltas`; `:1267` commit task.
- **`usage_for` flushes before reading** (`memory.rs:555-558`) — it is a WRITE; never call it per result on the query path.
- No batch usage reader exists; mirror `get_items_batch` (`redb_store.rs:271`).
- Archival reaches usage with no signature change: `AgentMemory::consolidate` (`memory.rs:1141`) passes `&self.store`; `resolved: HashMap<String, MemoryItem>` (`consolidate.rs:1052`).
- `retrieve_semantic` already batch-resolves `fused_keys` (`memory.rs:710-711`).
- `retrieve_for_topic`/`retrieve_by_tag` sort by timestamp, no decay (`memory.rs:632-633`); `retrieve_related` and `search_with_type` delegate to `retrieve_semantic`.
- Eviction (Step 4, `consolidate.rs:1596-1603`) keys on `archived_at` — unaffected.
- Harness: `eval::no_loss_probe(items, k, terms_per_query, retrieve)` (`eval.rs:305`), `NoLossReport::unreachable_rate()` (`:106`), `graph_lane::load_corpus(data_dir)` (`graph_lane.rs:324`, read-only on a copy).
- `AgentMemory::new(config, Box<dyn Embedder>)` (`memory.rs:271`); `MockEmbedder` is `pub`, always compiled; `MemoryConfig::concept_graph_enabled` (`config.rs:98`) → set `false` for probes.
- Production grace 365 d via `deploy/cron/amem-consolidate-cron.sh:50`; `ConsolidateOptions::default()` is 14.0 (`consolidate.rs:141`).

### WRONG — corrected
1. **`acted` does not exist.** `UsageRecord` (`types.rs:488-503`) = `surfaced, read, last_surfaced, last_read, day_bucket, day_increments`; `UsageKind` has two variants; spec-04 defers `acted` to stage 3b. Weight 3.0 has no field. **Adding it is forbidden here**: `UsageRecord` is bincode (`redb_store.rs:535,552`); a new field makes every USAGE row undeserialisable and `flush_usage_deltas` propagates that with `?` (`memory.rs:1249`), breaking the flush permanently.
2. **`reads_90d` is not computable.** Only cumulative counts + `last_*`; `day_bucket`/`day_increments` are the anti-gaming cap, not history. Approximated in R6. The `recurrence` term (re-scoring pass) is out of scope.
3. **There is no "365-day floor".** 365 = durable-kind ladder value (730 Global) and production `archive_grace_days`. Floors are `query_decay_floor` 0.3/0.1 and `decay_floor` 0.05. All five numbers stay unchanged.

---

## Overview

```
            HEAD                              spec-06
clock       item.metadata.timestamp           max(timestamp, last_read)
half-life   half_life_for(item, d)            half_life_for(item, d) × use_multiplier
```

`use_multiplier` is **exactly** `1.0` with no usage. The corpus's USAGE table is ~1 day old, so **the expected corpus-wide effect today is zero**; movement in the probe on an empty-usage corpus is a bug. The dangerous implementation is not "does nothing" but "re-times the entire corpus".

Both sites change together via one function: ranking-only → a used item ranks live and is archived that night; archival-only → kept alive but ranks as dead.

---

## Requirements

- **R1** `RedbStore::read_usage_batch(&self, keys: &[String]) -> Result<Vec<Option<UsageRecord>>>` — ONE `begin_read`, index-aligned, `None` for missing rows.
- **R2** In `search.rs`:
  ```rust
  pub fn last_touched(item: &MemoryItem, usage: Option<&UsageRecord>) -> DateTime<Utc>;
  pub fn use_half_life_multiplier(usage: Option<&UsageRecord>, now: DateTime<Utc>) -> f64;
  pub fn effective_half_life(item: &MemoryItem, usage: Option<&UsageRecord>, default_half_life: f64, now: DateTime<Utc>) -> f64;
  /// The ONLY way either decay site obtains its inputs.
  pub fn decay_inputs(item: &MemoryItem, usage: Option<&UsageRecord>, default_half_life: f64, now: DateTime<Utc>) -> (DateTime<Utc>, f64);
  ```
  `now` is a parameter. `temporal_decay_multiplier`, `half_life_for`, `query_decay_floor` unchanged.
- **R3** `last_touched = max(timestamp, last_read)`. `None` usage or `None` last_read → `item.metadata.timestamp` bit-identical.
- **R4** `last_surfaced` NEVER moves the clock (surfacing is the ranker grading its own homework → attractor loop). Used only for R6's recency gate.
- **R5** Tier weights, not a row count: `W = min(0.2·surfaced, 1.0) + 1.0·read` (`USE_WEIGHT_SURFACED`, `USE_WEIGHT_READ`, `SURFACED_WEIGHT_CAP`). Surfacing alone buys at most `1+ln 2 ≈ 1.6931`. `acted` (3.0) named in a doc comment only.
- **R6** `recent = max(last_read, last_surfaced) within RECENT_USE_WINDOW_DAYS = 90.0 of now`; `mult = recent ? clamp(1 + ln(1+W), 1.0, 5.0) : 1.0`. Approximates `reads_90d`; can under-credit, cannot over-credit stopped use.
- **R7** `USE_MULTIPLIER_MAX = 5.0` (review: 7 reads ≈ ×3.08, 50 ≈ ×4.93). Worst case: Global rule 730×5 = 3650 d; at importance 0.5 / floor 0.05 archived at ≈12,100 d. Grace untouched.
- **R8** `effective_half_life = half_life_for(item, d) × mult` — including the default branch. Ladder body/values/rules not edited.
- **R9 (ranking)** In `retrieve_semantic`: one `read_usage_batch(&fused_keys)` beside `get_items_batch`, zipped in; `now` read once:
  ```rust
  let (touched, h_eff) = crate::search::decay_inputs(item, usage_opt.as_ref(), half_life_days, now);
  let floor = crate::search::query_decay_floor(item);
  let decay = floor + (1.0 - floor) * temporal_decay_multiplier(touched, h_eff);
  ```
- **R10 (archival)** Step 3: one `store.read_usage_batch` over `resolved` keys before the loop; same `decay_inputs`. Pinned check, graph removal, `archive_item`, vector removal, counters unchanged and in order.
- **R11** `AgentMemory::consolidate` calls `flush_usage_deltas(&self.store, &self.usage_deltas)` BEFORE delegating — else a read in the current commit window is invisible and a just-read item can be archived.
- **R12** No store write on the query path: no `usage_for`, no per-item `read_usage`. Exactly one extra read txn per query.
- **R13 — THE CONTROL.** `decay_inputs(item, None, d, now) == (item.metadata.timestamp, half_life_for(item, d))` exactly; `use_half_life_multiplier(None, now) == 1.0` exactly; same for `Some(&UsageRecord::default())`. With empty USAGE, the archived key set and `retrieve_semantic` ordering are unchanged from HEAD. **Catches over-application: a fix that re-times the whole corpus.**
- **R14** `crates/core/examples/usage_retention_probe.rs <data_dir_copy> [--inject N] [--seed S]`: `load_corpus` → `AgentMemory` over the copy (`concept_graph_enabled: false`, `MockEmbedder`) → `no_loss_probe(&items, 10, 3, |q,k| retrieve_semantic(None,q,k))`. Prints raw: config (embedder, k, terms), item count, **USAGE row count**, hit/sibling/unreachable/skipped, `unreachable_rate()`, `mean_hit_rank`, every unreachable key + query. `--inject N` writes `read=5, last_read=now` rows for a deterministic sample **on the copy only**.

### Non-functional
- N1 no new dep. N2 no LLM. N3 no field on `UsageRecord`/`Metadata`; no second store, no four-float importance vector, no LLM re-scoring pass.
- N4 suite green; clippy `--workspace --all-targets` ≤ 29; fmt hunks ≤ HEAD count (156 last recorded — re-measure and record both).
- N5 cost: one read txn per query (batch over ≤ max(3k,20) candidates), one per consolidation.
- N6 measurements on a COPY only (redb single-writer).

---

## Architecture

- **Seam = the input pair, not the multiplier.** Ranking has a floor, archival doesn't; a shared final-multiplier helper needs a flag, and flags drift.
- **`now` as parameter** → deterministic tests, one instant per pass.
- **Cumulative-gated-on-recency** instead of windowed history (would need fields → bincode break). Recorded so it's not re-proposed.
- **`surfaced` counts weakly, hard-capped, never moves the clock.**
- **Exactly 1.0 at zero usage** (`ln 1 = 0`) → R13 asserts `==`, not tolerance; `unwrap_or(now)`, zero-epoch-as-touch, or folding into `default_half_life` all fail it.
- Rejected: `last_surfaced` in the clock; bumping `metadata.timestamp` on read (rewrites items on the query path, destroys authorship time, contends with the writer); second store / LLM pass / four-float vector.

---

## TDD Contract

Pure rows in `search.rs` `mod tests`; integration rows in new `crates/core/tests/integration_usage_retention.rs` (MockEmbedder, `_tmp/` via `test_support.rs`).

| id | test | given | expects |
|----|------|-------|---------|
| **R13** | `an_item_with_no_usage_decays_exactly_as_today` | every ladder kind × {Topic, Global} × ages {0,30,400} d, usage None | `decay_inputs == (timestamp, half_life_for(item,29.5))` **exact**. Catches default-half-life folding / non-1.0 baseline / corpus re-timing |
| **R13** | `an_absent_usage_row_is_not_a_recent_touch` | untagged, 400 d, None | `last_touched == timestamp`, not `now`. Catches `unwrap_or(now)` |
| **R13** | `a_zero_usage_record_behaves_exactly_like_no_record` | `Some(&UsageRecord::default())` | identical to None. Catches zero-epoch/`day_bucket` treated as a touch |
| **R13** | `consolidation_archives_the_same_keys_when_usage_is_empty` | 6-item corpus of mixed ages/kinds, USAGE empty, consolidate | archived key set == literal expected set; `memories_archived` == HEAD value. Catches corpus re-timing at archival |
| R3 | `the_clock_is_the_most_recent_touch` | written 400 d ago, last_read now−1 d | `last_touched == now−1 d` |
| R4 | `being_surfaced_does_not_reset_the_clock` | 400 d, last_surfaced now, last_read None | `== timestamp` |
| R5 | `the_tier_weights_are_what_counts_as_use` | (s5,r0) vs (s0,r1) | W == 1.0 both |
| R5 | `surfacing_alone_cannot_buy_unbounded_retention` | s=10_000, r=0, recent | mult ≤ 1+ln 2 |
| R6 | `stale_usage_stops_extending_the_half_life` | r=50, last_read now−200 d | mult == 1.0; last_touched == now−200 d |
| R6 | `recent_surfacing_keeps_the_window_open` | r=3 at now−120 d, last_surfaced now−2 d | mult > 1.0 |
| R7 | `frequent_use_extends_the_half_life_by_the_log_law` | r=7 recent | mult ≈ 1+ln 8 (±1e-9) |
| R7 | `the_multiplier_is_capped` | r=1_000_000 | mult == 5.0 |
| R8 | `the_kind_ladder_is_multiplied_not_replaced` | type:rule Global r=7 | == 730·(1+ln 8); None → 730 |
| R8 | `an_unknown_kind_still_starts_from_the_caller_default` | type:banana r=7 | == 29.5·mult |
| **R9** | `a_used_old_item_outranks_an_identical_unused_one` | two items identical but key, 300 d old; one read=5 at now; one query matching both via `retrieve_semantic` | used ranks strictly above, score strictly greater — through the **wired** path |
| **R10** | `a_recently_read_old_item_is_not_archived` | 400 d, imp 0.5, untagged, read=2 last_read now−1 d; consolidate | not archived, still live; same fixture without usage IS archived |
| R11 | `consolidation_sees_a_read_from_the_current_commit_window` | archivable old item, `get_item` (unflushed), consolidate | not archived; fails without the pre-flush |
| R1 | `read_usage_batch_is_index_aligned_and_sparse` | 5 keys, rows at 1,3 | len 5, Some at 1,3, order kept |
| R12 | `the_query_path_writes_nothing` | one `retrieve_semantic`, inspect USAGE without flushing | unchanged |

R13 is the acceptance control (four shapes of over-application). R9/R10 are the second acceptance: they fail if the pure functions are right but not wired.

---

## Evidence (raw output only)

**Copy (mandatory):** `cp -a <prod data dir> _tmp/spec06-probe-src`; `sha256sum` the `.redb` before and after every run. Never open the live dir. **If no production copy is obtainable, STOP and report — do not substitute a synthetic corpus.**

**E1 — before/after, real corpus, empty usage:** build `--example usage_retention_probe`; run at HEAD and after on the same copy. `unreachable_rate` and `mean_hit_rank` must be **identical** (USAGE is ~empty; R13). Any movement is a bug. Report alongside live baseline **6.8% / 2.34**, explaining any absolute difference (live used the real embedder; runner uses MockEmbedder). The gate is before-vs-after on the same copy; 6.8%/2.34 is the non-regression reference for the live re-measure after deploy — never present an offline number as the live one.

**E2 — exercises the change:** `--inject 200 --seed 42`. Required: injected items' mean hit rank improves vs E1-after; un-injected items' classification unchanged item-for-item (diff count **0**); overall unreachable rate not higher.

**E3 — gates:** `cargo test --workspace`; clippy ≤ 29; fmt ≤ HEAD; `git status --short crates/demo-repo/` empty.

---

## Falsification (each mutation MUST compile; paste diff, FAILING output, reverted PASSING output)

1. **Control:** at the archival site use `half_life_for(item, opts.half_life_days * 2.0)`. `consolidation_archives_the_same_keys_when_usage_is_empty` must FAIL.
2. **Clock at the tested site:** make `last_touched` return `item.metadata.timestamp`. `a_used_old_item_outranks_an_identical_unused_one` must FAIL; `a_recently_read_old_item_is_not_archived` should fail too — if only one fails, the seam is not shared.
3. **Site split:** revert only archival to `temporal_decay_multiplier(item.metadata.timestamp, half_life_for(item, opts.half_life_days))`. The archival test must FAIL while the ranking test passes ("ranks live, gets archived").

State which existing tests changed and why. `search.rs:266-368` tests and `an_unpinned_item_archives_exactly_as_before` (`integration_consolidate.rs:643`) must pass **unmodified**.

---

## Exit Criteria (from `/projects/amem`)

- [ ] `cargo test --quiet -p agent-memory-core --lib search:: 2>&1 | grep -qE "^test result: ok\. [1-9]"`
- [ ] `cargo test --quiet -p agent-memory-core --test integration_usage_retention an_item_with_no_usage_decays_exactly_as_today 2>&1 | grep -qE "^test result: ok\. [1-9]"`
- [ ] same for `consolidation_archives_the_same_keys_when_usage_is_empty`, `a_used_old_item_outranks_an_identical_unused_one`, `a_recently_read_old_item_is_not_archived`, `consolidation_sees_a_read_from_the_current_commit_window`
- [ ] `cargo test --quiet -p agent-memory-core --test integration_consolidate an_unpinned_item_archives_exactly_as_before 2>&1 | grep -qE "^test result: ok\. [1-9]"`
- [ ] `cargo test --quiet -p agent-memory-core --test integration_usage 2>&1 | grep -qE "^test result: ok\."`
- [ ] `grep -q "pub fn decay_inputs" crates/core/src/search.rs`
- [ ] `grep -q "pub fn read_usage_batch" crates/core/src/store/redb_store.rs` (body has exactly one `begin_read`)
- [ ] `grep -q decay_inputs crates/core/src/memory.rs && grep -q decay_inputs crates/core/src/consolidate.rs`
- [ ] `! grep -nE "temporal_decay_multiplier\(\s*item\.metadata\.timestamp" crates/core/src/memory.rs crates/core/src/consolidate.rs`
- [ ] `! grep -n usage_for crates/core/src/search.rs crates/core/src/consolidate.rs`
- [ ] `! grep -nE "^\s*(pub )?acted" crates/core/src/types.rs`
- [ ] `! grep -n retrieval_count crates/core/src/types.rs`
- [ ] `retrieve_semantic` contains exactly one `read_usage_batch` call
- [ ] `cargo build --release -p agent-memory-core --example usage_retention_probe`
- [ ] `cargo test --workspace --quiet 2>&1 | grep -cE "^test result: (ok|FAILED)" | awk '$1 >= 29 {exit 0} {exit 1}'`
- [ ] `cargo clippy --workspace --all-targets 2>&1 | grep -cE "^warning|^error" | awk '$1 <= 29 {exit 0} {exit 1}'`
- [ ] `cargo fmt --all -- --check 2>&1 | grep -c "^Diff in"` ≤ HEAD count (record both)
- [ ] `git status --short crates/demo-repo/` empty; `git diff --quiet -- specs/`

Prose: raw output of every command; E1 before/after with sha256 + USAGE row count; E2 breakdown with untouched diff count; the three mutations (confirm each compiled); existing tests changed or "none"; measured worst-case `effective_half_life` on the copy.

---

## Guardrails

- G1 don't edit this spec; STOP on a wrong premise. G2 don't commit. G3 don't weaken/skip/ignore/delete tests.
- G4 no field on `UsageRecord` or `Metadata` (bincode).
- G5 don't change `half_life_for`, `query_decay_floor`, `temporal_decay_multiplier`, ladder values, `decay_floor`, `archive_grace_days`.
- G6 `last_surfaced` never moves the clock.
- G7 don't touch `retrieve_for_topic`/`retrieve_by_tag`.
- G8 never open the live data dir; `--inject` writes only to the copy.
- G9 no new dep, no LLM, no second store, no four-float vector.
- G10 never modify/import/reference `crates/demo-repo/`.
- G11 raw output, never summed totals.

Error handling: `read_usage_batch` failure on the **query** path → log, fall back to None (today's behaviour). On the **archival** path → fail loudly (`?`); silent fallback would archive items usage should have saved (KNOWLEDGE-PRESERVATION). Comment the asymmetry at both sites. Future `last_read` (skew): no panic, counts as recent, mult ≤ 5. `u32::MAX` counts: no overflow, clamp holds.

---

## Deliberately not in this part
`acted` + feedback route (needs a field → own spec); `read/surfaced < 0.05` demotion; C55 IDF boosting; `recurrence` term; windowed history; condense-before-evict; bumping timestamp on read.

---

## Files to Modify

| File | Change |
|------|--------|
| `crates/core/src/store/redb_store.rs` | `read_usage_batch` (R1) |
| `crates/core/src/search.rs` | constants + 4 pure fns + unit tests (R2–R8) |
| `crates/core/src/memory.rs` | `retrieve_semantic` wiring (R9, R12); flush in `consolidate` (R11) |
| `crates/core/src/consolidate.rs` | Step 3 batch read + `decay_inputs` + loud errors (R10) |
| `crates/core/tests/integration_usage_retention.rs` | new |
| `crates/core/examples/usage_retention_probe.rs` | new (R14) |
| `crates/core/src/README.md` | one line: decay clock = last touch |
| `docs/ops/MEASUREMENT-HARNESS.md` | record E1/E2 |

Not modified: `types.rs`, the three existing decay fns, `retrieve_for_topic`/`retrieve_by_tag`, `MemoryService` (no trait change; the `consolidate_parity.rs` stub needs no change), cron, `crates/server/`, `crates/mcp/`, `specs/`, `HANDOFF.md`, `crates/demo-repo/`.
````
