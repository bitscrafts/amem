# spec-09 AMENDMENT — implement opus's ordered fixes 1–5
#: depends=- status=- block=-

Append this as **spec-09b** (`specs/10-graph-lane-pair-the-arms-and-fix-the-round-trip.md`).
It executes, in opus's stated order, the fixes its re-review requires before ANY
recovery number from the masked protocol can be trusted.

Read first:
- `specs/09-graph-lane-a-harness-that-can-see-the-lane-and-a-df-that-counts-items.md`
  (the contract that landed, `b418c8e`)
- `docs/04-development/2026-09-25-opus-concept-graph-replan.txt` (`(d)` harness definitions)
- `/projects/_tmp/spec09-rereview.md` — opus's review, sections 1–6 and the
  "Order of fixes" list at the end.

---

## Verified premises (I re-measured each of these myself)

- **The round trip is lossy over a sweep.** `graph_roundtrip` on
  `/projects/_tmp/c48-corpus` (1187 items):
  fresh rebuild `nodes=137923 edges=1266039`; after a full remove+restore sweep
  `nodes=137862 edges=1279440`. Delta `nodes −61, edges +13401`; edge count grows
  monotonically (1266025 → 1279440 → …). So the graph DRIFTS as the sweep runs.
  File `crates/core/examples/graph_roundtrip.rs`, measured `a2c8f49`.
- **The two arms drift differently.** `Arm::Null` does `continue` *before*
  `graph.remove_item`/`index_item` when no candidate exists (158 of 1187 items at
  the current df rule), so at any given index the two arms hold different graphs.
  Site: `crates/core/src/graph_lane.rs`, the `Arm::Null => { … if candidates.is_empty() { rep.skipped += 1; continue; } }` block.
- **The impossible number.** Null reports `seeds_with_df1 = 92` where Raw reports
  `57`, though Null's seed is drawn with `**d == target_df == content_df(anchor)`
  and Null's population is a subset of Raw's. With a STABLE graph (no round trip)
  the protocol picks **272** df=1 anchors (`graph_df1_diag`, both modes measured).
- **The Null match is exact, not bucketed.** `filter(|(c, d)| **d == target_df …)`
  — the spec (lines 117, 175–178) asks for a **df BUCKET**.
- **`lost` is unreachable in the masked arm** because `masked_eligible` guarantees
  `raw_hit == 0`, so `rep.lost` can never increment there. G2 as designed needs the
  FUSED comparison on UNMASKED seeds, which does not exist yet.
- **`masked_eligible` uses substring matching** (`contains(part)`), so `test` is
  excluded by an item containing `latest`. Both arms are affected equally.

---

## The fixes, in opus's order

### 1. Pair the arms over ONE population, with a bucketed df match

- Both arms must measure the **same items**, in the same order, with the **same
  graph state**. Restructure so the round trip happens **once per item, before any
  arm-specific branch**, and so an item with no candidate for one arm is skipped for
  **both** (report it as a paired skip).
- Replace `**d == target_df` with a **bucket**: `bucket(df)` = `{1}`, `{2}`, `{3}`,
  `{4–5}`, `{6–8}`, `{9–16}`, `{17–32}`, `{33–62}`, `{63+}` (opus's re-plan §(d)).
  The Null candidate must come from the **same bucket** as the term it replaces,
  and of the **same kind** (unigram vs bigram).
- Add a paired-outcome structure so McNemar is computable later: per item, the
  outcome under `Raw` and under `Null`, not just two totals.

### 2. Replace the null with "same seed, randomised expansion"

This is the fair null, and it isolates the one thing under test.
- Keep the **Raw arm's masked seed for BOTH arms** (same query, same graph state).
- For the Null arm, replace **each expansion term** Raw would emit with a concept
  from the **same bucket and same kind**, chosen deterministically by FNV hash of
  `(item.key, slot)`.
- So the two arms differ **only** in the expansion, not in seed selection.

### 3. Report the "anchor in expansion" share

- The Raw arm's seed is chosen *because it is graph-adjacent to one of the target's
  own concepts* (`c`), so `c` is likely in the expansion **by construction**. Report,
  for Raw hits, the share where the anchor `c` is among the expansion terms.
- Opus's prediction: most of them. If it is near 100%, the current rate measures the
  selection rule. **This is the diagnostic that tells us which** — report the number
  whatever it says.

### 4. Add the sibling-seeded protocol (relevance from OUTSIDE the graph)

The deepest problem: even with a fair null, relevance is still *defined by the
graph*, so a graph lane scored against graph-generated labels will look good.
- Pick the seed from a **sibling item's** concepts via `eval::key_family`
  (`crates/core/src/eval.rs:280`), **excluding activity families**.
- Keep the seed absent from the target (`masked_eligible`).
- **Do not require any adjacency** between the seed and the target.
- Report Raw vs the fair null on THAT population.

### 5. Add the fused unmasked harm arm (this is what G2 needs)

- `lost`'s definition ("raw found it, the lane alone would not") is the wrong
  comparison — the lane is **never used alone**, it is fused.
- Implement the comparison the re-plan actually specifies: **fused
  `[BM25(seed), lane]` vs `BM25(seed)` alone** at top-10, on **unmasked** seeds
  with `df >= 2`, counting **hits gained** and **hits lost**. That is G2.

### 6. Re-run and explain the 92 vs 57

After 1–2 the impossible number must be **gone** (paired populations, same seeds).
If it is still present, STOP and report — do not paper over it.

### 7. Report the round-trip fidelity as a standing check

`graph_roundtrip` must be runnable and its `delta` reported. Until fix 1 makes the
sweep pairing explicit, the drift is real: either make the sweep use a **fresh graph
per item** (expensive but exact), or make `remove_item`/`index_item` a true inverse.
**State which you chose and why.** Prefer the exact one if the cost is tolerable on
1187 items; measure the cost and report it.

---

## Requirements

- **R1 (paired populations)**: both arms measure the identical item set; the paired
  skip count is reported. Test: run both arms, assert `raw.total == null.total` and
  that the per-item key sequences are equal.
- **R2 (bucketed match)**: the null candidate comes from the same df bucket and the
  same kind. Test: a fixture where an exact-df candidate is absent but a
  same-bucket candidate exists — the old exact rule skips, the new one measures.
- **R3 (same seed both arms)**: test asserts the seed sequence is identical across
  arms for the same corpus.
- **R4 (anchor-in-expansion share)**: reported per arm; test asserts it is computed
  and bounded `0.0..=1.0`, and that it is non-zero on a fixture where the anchor is
  by construction reachable.
- **R5 (sibling-seeded protocol)**: seeds come from `key_family` siblings, activity
  families excluded, no adjacency required. Test asserts the seed is from a sibling
  and absent from the target.
- **R6 (fused harm arm)**: `gained`/`lost` computed against fused-vs-raw at top-10 on
  unmasked seeds with df ≥ 2. Test asserts both counters are computed and that the
  comparison is fused (not lane-alone).
- **R7 (round-trip fidelity)**: `graph_roundtrip` reports `delta`; a test asserts
  the sweep leaves the graph **equal to a fresh rebuild** under whichever strategy is
  chosen. If the strategy is "fresh graph per item", assert per-item equality.

## Non-functional

- **N1**: no production behaviour change. Nothing wired to a reader.
- **N2**: no new dependencies.
- **N3**: clippy **0**, fmt **0**, test count may only go up.
- **N4**: `a_rebuilt_graph_equals_an_incrementally_built_one` stays green, unmodified.
- **N5**: no snapshot file.

## Guardrails

- Do NOT edit the spec. Do NOT commit. Do NOT weaken or delete a test.
- Do NOT add `#[allow(...)]` for clippy.
- Do NOT change `df_cap`, `is_retired_hub`, `retire_hubs` — **unless fix 7's exact
  strategy requires it, in which case STOP and report instead of changing them**
  (they are pinned by tests, and changing them changes production pairing).
- Do NOT wire anything to a reader. No PPMI (that is stage 2, a separate spec).
- Report raw output, unsummed. Report anything you could not do.
- English only.

## Exit criteria

- [ ] `cargo test --quiet -p agent-memory-core --test integration_graph_lane 2>&1 | grep -qE "^test result: ok\. [1-9]"` — the lane suite passes (R1–R6)
- [ ] `cargo test --quiet -p agent-memory-core --test integration_graph_derived 2>&1 | grep -qE "^test result: ok\. [1-9]"` — invariant green (N4)
- [ ] `cargo test --no-fail-fast --offline 2>&1 | grep -cE "^test result: FAILED" | grep -qx 0` — no failing binary (N3)
- [ ] `cargo clippy --workspace --all-targets --all-features --offline 2>&1 | grep -cE "^(warning|error)" | grep -qx 0` — clippy zero (N3)
- [ ] `cargo fmt --all -- --check 2>&1 | grep -c "Diff in" | grep -qx 0` — fmt zero (N3)
- [ ] `git diff --quiet -- deploy/ crates/server/ crates/mcp/` — nothing deployable or serving touched (N1)
- [ ] `! git diff --name-only | grep -qE '^specs/'` — spec untouched (G)
- [ ] `uv run specs/checks/09-df-counts-items.py` — the stage-0 criterion still passes (no regression)
