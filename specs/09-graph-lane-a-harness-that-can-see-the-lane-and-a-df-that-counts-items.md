# amem — spec-09: Graph lane: a harness that can see the lane, and a df that counts items
#: depends=- status=pending block=-

- **Project**: `/projects/amem`
- **Priority**: the graph's value is currently unmeasured because the harness cannot
  observe it; every later stage of the re-plan depends on this landing first.
- **Status**: SPECIFIED — not yet dispatched · *(lifecycle: SPECIFIED → IN PROGRESS
  on dispatch → IMPLEMENTED — awaiting review → DONE after the orchestrator
  commits and updates HANDOFF.md)*
- **Source**: register C95/C96; re-plan `docs/04-development/2026-09-25-opus-concept-graph-replan.txt`
  (stage 0 and stage 1)
- **Depends-On**: none

---

## Verified Premises

- `crates/core/src/graph_lane.rs:216-235` — `SeedMode::ContentConcepts` sorts the
  item's concepts by ascending content df and then `c.truncate(seed_terms)`. The
  FIRST entries are therefore the RAREST, which on this corpus means **df = 1**.
  Confirmed by reading; confirmed by measurement (below).
- `crates/core/src/graph.rs:339-389` — `remove_item` decrements df and edge
  weights, drops edges that reach 0, then calls `prune_orphans` (:388).
- `crates/core/src/graph.rs:711` — `prune_orphans` removes nodes with no edges.
- `crates/core/src/graph.rs:397-399` — `related()` returns `vec![]` when the
  concept is not a node.
- `crates/core/src/graph_lane.rs:245-275` — the LOO loop calls
  `graph.remove_item(&item.content, …)` before `expand_query`, then restores with
  `index_item`. So a df = 1 seed's node is gone during the measurement.
- `crates/core/src/graph.rs:305-316` — `index_item`'s df loop iterates
  `sequence`, which is `concept_sequence(...)`; `concept_sequence`
  (`graph.rs:1046-1053`) pushes **every token position** and every
  `format!("{token}_{next}")`, and does **not** deduplicate.
- `crates/core/src/graph.rs:308-309` — the comment above that loop states
  *"each distinct concept in this item counts once, so `df` is a true item count,
  not a token count."* **The comment and the code disagree.**
- `crates/core/src/graph.rs:316` — the same loop calls `inner.is_retired_hub(&a)`
  / `&b`, so `df` decides **which pairs are created**.
- `crates/core/src/graph.rs:121-129` — `df_cap()` is
  `max(MAX_DF_ABSOLUTE=8, floor(0.20 · live_items))`.
- `crates/core/src/eval.rs:268-276` — `document_frequencies` counts over
  `candidate_terms` (key segments and tags), a **different vocabulary** from the
  graph's content concepts. Not used by this spec's fix, recorded to avoid
  conflating the two.

**Measured on the live corpus copy (`/projects/_tmp/c48-corpus`, 1187 items) with
`crates/core/examples/graph_stage0.rs`, written as part of the re-plan:**

```
F1  seeds with df=1 (die under LOO) : 2334
    seeds with df>=2               : 40        -> 98.3% of seeds are df=1
    items whose BOTH seeds are df=1: 1165/1187 -> 98.1% get ZERO expansion
F2  concepts compared              : 137923
    inflated (occurrences > items) : 10340  (7.5%)
    item: items=345 occurrences=2082 · pidag: 523/1306 · model: 596/1109
    concepts over hub cap by ITEM-df       : 61
    concepts over hub cap by OCCURRENCE-df : 124
```

---

## Overview

The concept graph cannot currently be evaluated. Two independent defects make the
only measurement instrument unable to observe the thing it is measuring:

**Defect 1 — the harness measures its own leave-one-out step.** `ContentConcepts`
seeds rarest-first, so its seeds are `df = 1` concepts. Under leave-one-out the
target item is subtracted from the graph; a `df = 1` concept has edges only from
that item, so `remove_item` drives them to 0, drops them, and `prune_orphans`
deletes the node — after which `related()` returns `[]` for that seed. **Expansion
is therefore empty regardless of the scoring rule**, and the item can never be
recovered. Measured: 98.1% of items are in this state. The published rate
(`recovered / raw_bm25_miss`) divided by a population that could not be recovered.

**Defect 2 — `df` counts occurrences, not items.** `index_item` walks a
non-deduplicated sequence, so a word used ten times in one item gets `df += 10`,
contradicting the comment directly above it. This is not cosmetic: the same `df`
drives `is_retired_hub`, so 63 concepts are wrongly retired from pairing. It is
also the marginal that the planned PPMI scoring will use, so leaving it wrong
would corrupt the next stage too.

This spec fixes both, and rebuilds the harness so the lane is measurably
observable. It does NOT build the scoring stage or wire any reader — those are
spec-10 (stages 2–3) and spec-11 (stages 4–6).

---

## Requirements

### Functional

- **R1 (df counts items)**: `GraphInner::df` must count, for each concept, the
  number of live **items** containing it — not the number of occurrences.
  Increment/decrement over the **deduplicated** per-item concept set, through one
  shared helper used by both `index_item` and `remove_item`, so the two paths
  cannot disagree about what an item contributes.
- **R2 (df equals the harness's own map)**: `GraphInner::df` after
  `rebuild_from_items` must equal `graph_lane::content_document_frequencies`
  over the same items. These are two independent implementations of the same
  quantity; the test asserting equality is what keeps the graph's marginal and
  the harness's marginal from drifting apart.
- **R3 (harness reports its own blindness)**: `LooReport` must carry the seed
  diagnostics that make Defect 1 visible instead of silent: the number of seeds
  chosen, the number whose `df == 1`, and the number of items whose expansion came
  back **empty**. `summarize()` must print them.
- **R4 (a protocol that can see the lane)**: add `masked_seed_recovery`, a
  leave-one-out measurement whose query concept is **not in the target item's key
  or tags**, and whose lane query **excludes the seed's own tokens**. Rationale:
  the existing protocol queries an item with its *own* words, which is not
  vocabulary mismatch, and its lane query re-includes the seed, so a "recovery"
  can be raw BM25 finding the seed again. The masked protocol measures what the
  lane exists for — the user's word is absent from the item, its associates are
  not.
- **R5 (arms)**: `masked_seed_recovery` must support at least two arms over the
  same population: `Raw` (rank neighbours by raw edge weight — today's
  `related()`) and `Null` (frequency-matched random concepts drawn from the same
  df bucket, chosen deterministically). The comparison `Raw − Null` is the only
  thing that makes any later number interpretable; without a null arm a rate has
  no baseline.
- **R6 (harm arm)**: a measurement of how often the lane query **costs** a hit
  the raw query would have had. Report `gained` and `lost` counts. The external
  evidence (arXiv:2608.28978, specific-turn recall 0.911 → 0.607) says the
  failure mode is losing hits, so it must be counted from the start.

### Non-Functional

- **N1**: retrieval behaviour must not change. `retrieve_semantic`,
  `search_with_type`, the REST routes and the MCP tools must produce
  **byte-identical** results before and after this spec. Nothing in this spec is
  wired to a reader.
- **N2**: no new runtime dependencies.
- **N3**: the quality gate stays green — clippy **0**, fmt **0**, and the test
  count may only go up.
- **N4**: `a_rebuilt_graph_equals_an_incrementally_built_one`
  (`crates/core/tests/integration_graph_derived.rs`) keeps passing, **unmodified**.
  It is the invariant that this change is most likely to break, and it is the
  test that caught the previous enrichment double-count.
- **N5**: no snapshot file. `concept-graph.json` must not be created.
- **N6**: the production config is untouched. `concept_graph_enabled` stays
  `false` in `deploy/systemd/amem.service`; this spec changes no deployed file.

---

## Architecture

```mermaid
flowchart TD
    A["item content + tags"] --> B["concept_sequence()<br/>(position-ordered, NOT deduped)"]
    B --> C["window_pairs() -> edges<br/>(unchanged; weight = df(a,b))"]
    B --> D["NEW: dedup set<br/>(one entry per distinct concept)"]
    D --> E["GraphInner::df<br/>increments per ITEM"]
    E --> F["is_retired_hub()<br/>now sees a true item count"]
    C --> G["graph_lane harness"]
    E --> G
    G --> H["NEW: masked_seed_recovery<br/>Raw arm / Null arm / harm arm"]
    H --> I["LooReport diagnostics<br/>seeds, df=1 count, empty-expansion count"]
```

**Key decision — fix `df` at the increment site, not by deduplicating
`concept_sequence`.** `concept_sequence` is the input to `window_pairs`, and
`window_pairs` deliberately consumes positions (a bigram must sit adjacent to its
constituents). Deduplicating the sequence would destroy the adjacency that
spec-05 R4 depends on and silently change every edge weight. So the dedup happens
**only for the df accumulation**, leaving the pairing path byte-identical. Rejected
option: making `concept_sequence` return a deduplicated set — it would break
`window_pairs`, `extract_concepts`' documented ordering, and the shape tests.

**Key decision — add a new protocol rather than change the existing one.** The
existing `leave_one_out_recovery_seeded` produced the numbers in
`CONCEPT-GRAPH.md` and the register (1.6%, 3.2%, 6.9%, 5.7%). Changing it in place
would make those historical numbers uncomparable and would silently rewrite the
record of a decision. The new protocol is additive; the old figures stay
attributable to the old code.

**Key decision — a null arm over a frequency-matched bucket.** A null arm drawn
from anywhere would be trivially weak (most concepts are `df = 1` and almost all
are singletons), and the lane would look good for the wrong reason. Matching the
df bucket makes the null a genuine control for "a term of comparable rarity, not
chosen by the graph".

**What this spec is not**: it does not add PPMI, does not add a seed-band rule,
does not add an RRF lane, does not add a flag, does not route `retrieve_related`,
and does not touch `deploy/`. It produces a harness that can measure those later
stages, and a `df` that is correct for them to use.

---

## TDD Contract

| id | test | given | expects |
|----|------|-------|---------|
| R1 | `df_counts_items_not_occurrences` | one item whose content contains the word `alpha` ten times | `df("alpha") == 1` |
| R1 | `df_is_unchanged_by_repetition` | **control**: two items, each containing `alpha` once | `df("alpha") == 2` (the fix must not collapse distinct items) |
| R1 | `df_decrements_once_per_item` | index one item containing `beta` five times, then `remove_item` it | `df("beta")` absent / 0, and no edge survives |
| R2 | `graph_df_equals_the_harness_df` | a fixture corpus | `graph df == content_document_frequencies(items)` for every concept |
| R2 | `graph_df_equals_the_harness_df_on_real_shape` | a corpus with repeated words and bigrams | equality holds (the naive fix passes the first; this fails it if dedup is done per-token-pair instead of per-item) |
| R3 | `the_report_counts_df1_seeds` | a corpus where every item's rarest concept is a singleton | `report.seeds_with_df1 == report.seeds_chosen` |
| R3 | `the_report_counts_empty_expansion` | **control**: a corpus where seeds have `df >= 2` | `report.items_with_empty_expansion == 0` (fails if the counter is incremented unconditionally) |
| R4 | `masked_seed_is_absent_from_the_item` | any item | the chosen masked seed's tokens appear in neither `item.key` nor `item.metadata.tags` |
| R4 | `masked_lane_query_excludes_the_seed` | any item with a non-empty expansion | no token of the seed appears in the lane query string |
| R4 | `masked_protocol_reports_a_population` | a corpus large enough to have eligible seeds | `report.total > 0` — a protocol that matched nothing must not report a clean zero |
| R5 | `the_null_arm_draws_from_the_same_df_bucket` | a run with a fixed corpus | every null term's item-df is in the same bucket as the term it replaces |
| R5 | `the_null_arm_is_deterministic` | the same corpus, run twice | identical null selections (no RNG without a fixed seed) |
| R6 | `the_harm_arm_counts_gained_and_lost` | a corpus with a planted association | `gained >= 1` and the counters are reported, not summed into a single number |

**R1's `df_counts_items_not_occurrences` is the acceptance test, and it fails on
the current code.** Write it first, run it, and paste the failure — the current
code returns `10`, not `1`. It also fails on the naive fix that dedups the
`window_pairs` input instead: that version changes edge weights, so
`a_rebuilt_graph_equals_an_incrementally_built_one` (N4) goes red while R1 goes
green. **Both** must be pasted.

**R3's `the_report_counts_empty_expansion` is the counter-case.** A plausible
implementation increments an "empty expansion" counter every time
`expand_query` yields nothing for any reason, including a legitimately empty
corpus — which would report the harness as blind when it is not. The control
requires the counter be `0` when seeds genuinely have `df >= 2`.

**R5's two tests together are the anti-vacuity pair.** A null arm that draws from
the whole vocabulary would pass the determinism test and be useless; a null arm
that draws correctly but via an unseeded RNG would pass the bucket test and be
irreproducible. Neither test alone protects the arm.

---

## Exit Criteria

- [ ] `cargo test --quiet -p agent-memory-core --test integration_graph_lane 2>&1 | grep -qE "^test result: ok\. [1-9]"` — the lane suite runs and passes. **Note: the acceptance test lives in the INTEGRATION target, not `--lib`.** An earlier draft of this criterion said `--lib graph::tests`, which selects no binary containing the test, matches zero tests and prints nothing — the "filter scoped to the wrong package/target" trap. Always name the target the test actually lives in: `crates/core/tests/<x>.rs` → `--test <x>`.
- [ ] `cargo test --quiet -p agent-memory-core --test integration_graph_derived 2>&1 | grep -qE "^test result: ok\. [1-9]"` — the derived-invariant suite passes, unmodified (N4)
- [ ] `cargo test --quiet -p agent-memory-core --test integration_graph_lane 2>&1 | grep -qE "^test result: ok\. [1-9]"` — the lane suite runs and passes (R3, R4, R5, R6)
- [ ] `uv run specs/checks/09-df-counts-items.py` — asserts the acceptance test
      exists, that **both** df sites (`index_item` ~:310 and `remove_item` ~:349)
      iterate a deduplicated view, that the pairing path is untouched, and that
      the doc comment's claim is true (R1). **This script was three-way verified
      before dispatch**: FAIL on this tree (exit 1), PASS on a simulated correct
      fix (exit 0), FAIL on the wrong shape that dedups `concept_sequence` itself
      (exit 1, naming both lines).
- [ ] `cargo test --no-fail-fast --offline 2>&1 | grep -cE "^test result: FAILED" | grep -qx 0` — no failing test binary anywhere (N3)
- [ ] `cargo clippy --workspace --all-targets --all-features -- --deny warnings 2>&1 | grep -cE "^(warning|error)" | grep -qx 0` — clippy zero (N3)
- [ ] `cargo fmt --all -- --check 2>&1 | grep -c "Diff in" | grep -qx 0` — fmt zero (N3)
- [ ] `git diff --quiet -- deploy/systemd/amem.service crates/server/src/config.rs` — no deployed file or production config touched (N6)
- [ ] `test ! -f crates/core/concept-graph.json && test ! -f concept-graph.json` — no snapshot file appeared (N5)
- [ ] `! git diff --name-only | grep -qE '^specs/'` — this spec is not edited (G1)
- [ ] `! git diff --name-only | grep -qE '^deploy/'` — nothing deployable changed (N6)
- [ ] `git diff --name-only | grep -qE 'crates/core/src/graph\.rs'` — the df fix landed where it belongs (R1)
- [ ] `git diff --name-only | grep -qE 'crates/core/src/graph_lane\.rs'` — the harness change landed where it belongs (R3–R6)

**Prose criteria**:

1. **Paste the R1 failure on the pre-fix code.** The test must fail with the
   actual number printed (expected `1`, measured `10` or similar) — a summary is
   not acceptable. This is the proof the test can detect Defect 2 at all.
2. **Paste the N4 result on the naive-fix variant** (dedup applied to the
   `window_pairs` input rather than to df accumulation): the derived-invariant
   test must go red. Then revert that variant and paste both tests green.
3. **Paste the raw `graph_stage0` output before and after**, `_nodes/_edges` and
   the F1 line: `seeds with df=1` must drop from `2334` to a small number, and
   `items whose BOTH seeds are df=1` from `1165` toward zero. If the fix to R1
   does not move those numbers, say so — do not report success.
4. Test counts pasted raw, one line per binary, **unsummed**.
5. State plainly which of R1–R6 you did NOT implement, if any, rather than
   reporting partial work as complete.

---

## Guardrails

- **G1 — do NOT edit this spec.** If it is wrong, STOP and report it.
- **G2 — do NOT commit.** Leave work in the working tree.
- **G3 — do NOT weaken, skip or delete an existing test.** Adding tests is
  expected. If `a_rebuilt_graph_equals_an_incrementally_built_one` fails, the
  implementation is wrong — not the test. **Do not adapt the test to pass.**
- **G4 — do NOT regenerate a pinned fixture.**
- **G5 — no hardcoded absolute paths.** Test artefacts under `_tmp/`.
- **G6 — report raw output, never summed totals.**
- **G7 — do NOT add `#[allow(...)]`** to reach clippy zero. Fix the cause.
- **G8 — do NOT deduplicate `concept_sequence` itself.** Only the df accumulation
  dedups. See the Architecture decision.
- **G9 — do NOT wire anything to a reader.** No RRF lane, no route, no flag, no
  change to `retrieve_semantic`. This spec produces a measurement, not a feature.
- **G10 — do NOT change `df_cap`, `is_retired_hub` or `retire_hubs`.** They are
  pinned by tests (`graph.rs:1375-1572`). Fixing `df` changes their *input*
  correctly; changing them is a separate decision.
- **G11 — English only** in code, comments and all commit-bound text.

### Error handling expectations

- The masked protocol must **fail loudly** when it finds no eligible seed
  population, rather than reporting a clean `0.0` rate. A measurement over an
  empty population is undefined, not zero — follow the existing precedent in
  `LooReport::recovery_rate()` which returns `Option<f64>` / `None` for exactly
  this reason.
- The `Null` arm must be **deterministic**. A null arm that changes between runs
  makes every comparison unfalsifiable.
- `df` must never silently saturate. `remove_item` currently uses
  `saturating_sub`; keep that, but the new shared helper must not decrement a
  concept the item did not contain (F3's leak). If that cannot be guaranteed
  cheaply, report it as an open question rather than guessing.

---

## Files to Modify

| File | Change |
|------|--------|
| `crates/core/src/graph.rs` | `index_item`: accumulate `df` over a per-item deduped set via a shared helper (R1). `remove_item`: decrement over the same set, same helper (R1). Doc comment at :308 corrected to match. |
| `crates/core/src/graph_lane.rs` | `LooReport`: seed diagnostics + empty-expansion count (R3). New `masked_seed_recovery` with `Raw`/`Null` arms and the harm counters (R4–R6). `summarize()` prints the diagnostics. |
| `crates/core/src/lib.rs` | export anything new that the lane tests need (only if required). |
| `crates/core/tests/integration_graph_lane.rs` | the new TDD Contract tests (R1–R6). |
| `crates/core/examples/graph_stage0.rs` | reuse the F1/F2 measurement as the before/after proof (prose criterion 3). |
| `specs/checks/09-df-counts-items.sh` | the script criterion for R1. |

**Not modified**: `crates/server/**` · `crates/mcp/**` · `deploy/**` · `specs/**`
(except the new `checks/` script) · `crates/core/src/memory.rs` (retrieval
untouched, N1) · `crates/core/src/eval.rs` (its `document_frequencies` is a
different vocabulary and stays as-is) · `crates/core/src/graph.rs`'s
`window_pairs`, `df_cap`, `is_retired_hub`, `retire_hubs` (G8, G10).
