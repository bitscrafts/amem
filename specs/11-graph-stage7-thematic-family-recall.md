# Spec: concept graph — stage 7, the thematic (family) recall gate
#: depends=- status=pending block=-

**Project**: `/projects/amem`
**Phase**: stage 7 of the opus graph re-plan (`docs/04-development/2026-09-25-opus-concept-graph-replan.txt`)
**Status**: ready to dispatch

## Overview

Stages 0–6 of the re-plan measured the graph's **local** lane and it does not ship:
two independent protocols (masked-with-anchor-removed 2.19% vs null 0.93%; sibling-seeded
2.38% vs null 0.68%) agree at ~2%, far under opus's ≥10-point G1 bar (`C99`, `C100`).

Stage 7 asks the **different** question the external literature says graphs may
actually answer: **thematic** retrieval. arXiv:2506.05690 finds graphs pay on
hierarchical / global questions and underperform on local ones; Microsoft GraphRAG's
global search and LightRAG's dual-level mode are the same bet. Our local gate
measured the wrong query class for that bet.

The mechanism the lane is being tested for here is: an item inside a *family* of
related items should be reachable from a sibling's vocabulary, because the graph
bridges the family's shared concepts. **Relevance comes from `key_family`, which is a
property of the item keys — not of any graph edge** — so this protocol is not
self-labeled.

**Deliverable**: a measurement, and a verdict against a pre-registered gate. Not a
feature.

## Requirements

### Functional

R1. **Family recall protocol.** New public function in `graph_lane_paired.rs`:

```rust
pub struct FamilyReport {
    pub total: usize,          // items measured
    pub skipped: usize,        // item or its null had no candidate
    pub families: usize,       // distinct families with >= 3 members
    pub raw_recall_at_k: usize,// the sibling-seeded BM25 list recalled the target
    pub lane_recall_at_k: usize,// fused/sibling-expanded list recalled it
    pub null_recall_at_k: usize,// frequency-matched null list recalled it
}
pub fn family_recall(
    items: &[MemoryItem], index: &FulltextIndex,
    k: usize, hop: usize, expansion_limit: usize, hi_df: u32, mode: SweepMode,
) -> FamilyReport
```

**Eligibility** (all must hold, else the item is `skipped`):
- `key_family(item.key)` has **>= 3 members** in the corpus;
- the family does **not** start with `workspace/activity` (ledger rows are not topics);
- a **sibling seed** exists: a concept in a *sibling* item's vocabulary, **absent from
  the target**, with `2 <= df <= hi_df` (reuse the existing `sibling_seed`);
- a **frequency-matched null** replacement exists for every expansion term
  (reuse `null_replacement` + `df_bucket` + `is_bigram`), else `skipped`.

**Arms** (all computed on the SAME items, same seed, differing only in the query):
- `raw`: BM25 over the sibling seed alone.
- `lane`: BM25 over `[seed, graph_expansion(seed)]`, seed tokens stripped from the
  expansion (the containment rule).
- `null`: BM25 over `[seed, null_expansion]` — same term count, same df buckets,
  same kinds.

`recall_at_k` = the target item's key appears in the top-`k` of the respective list.
Report `k=20` (opus's stated metric) and also `k=10`.

R2. **NULL is the load-bearing control**, exactly as in the masked protocol. The gate
is expressed as points over NULL, not over raw, because raw is structurally 0
(the seed is absent from the target by construction — measured 0.00% in `C100`).

R3. **No new production surface.** This spec adds a measurement function and a probe
example only. It does not wire a lane, add a flag, or change `retrieve_semantic`.
If the gate passes, wiring is a *separate* spec (opus's stage 4/6), with its own
design; if it fails, nothing in production changes.

R4. **Probe**: extend `crates/core/examples/graph_paired.rs` to print the family
report (population, families, raw/lane/null counts and rates, the margin over NULL,
and the gate verdict). Keep it behind the existing `--harm`-style opt-in if the run
is slow, but it must be runnable in one command.

### Non-Functional

N1. **Deterministic.** Two runs on the same corpus produce identical counts.

N2. **O(n) over the corpus**, not O(n²): use ONE shared graph with the remove/restore
round trip (`SweepMode::Incremental`), as the other three protocols do. A per-item
rebuild is what made the harm arm take >40 minutes (`C100`).

N3. **A vacuous run must fail, not look green.** If `total == 0`, or if no family
qualifies, the probe prints `UNDEFINED` and the test asserts it — never 0.0%.

N4. English only, in code, comments, docs and commit messages.

## Architecture

```
key_family(item.key) ──► family membership (>= 3 members, non-activity)
                              │
                    sibling_seed(target, family)
                              │   (concept from a SIBLING, absent from target)
                              ├──► raw:  BM25(seed)                        ──► recall@k
                              ├──► lane: BM25(seed + graph expansion)      ──► recall@k
                              └──► null: BM25(seed + bucket-matched null)  ──► recall@k
                                                                                │
                                             gate: lane_recall - null_recall >= 10 pts
```

## TDD Contract

| Test Name | Input | Expected Output |
|---|---|---|
| `family_recall_reports_a_population_or_fails` | paired-corpus fixture with >= 3-member families | `total > 0`; a fixture with no 3-member family yields `total == 0` and the rate accessors return `None` |
| `family_recall_is_deterministic` | same fixture, two calls | identical `FamilyReport` fields |
| `family_recall_skips_activity_families` | fixture whose only 3-member family is `workspace/activity/...` | `total == 0`, `families == 0` |
| `family_lane_arm_differs_from_null_only_in_expansion` | fixture | lane and null lists have equal term counts; every pair matches df bucket and kind |
| `family_recall_arms_share_one_population` | fixture | `raw + skipped` accounting is consistent; every outcome carries all three arm results |
| `family_recall_reports_undefined_not_zero` | empty input | `lane_rate()` / `null_rate()` are `None`, not `0.0` |

## Exit Criteria

- [ ] `cargo test --quiet -p agent-memory-core --test integration_graph_lane 2>&1 | grep -qE "^test result: ok\. [1-9]"` — the lane suite (28 existing + 6 new) passes
- [ ] `cargo test --no-fail-fast --offline 2>&1 | grep -E "^test result" | awk -F'[ ;]+' '{p+=$4;f+=$6} END {exit !(f==0 && p>=415)}'` — full suite green, count not regressed
- [ ] `cargo clippy --workspace --all-targets --all-features --offline 2>&1 | grep -cE "^(warning|error)"` prints `0`
- [ ] `cargo fmt --all -- --check 2>&1 | grep -c "Diff in"` prints `0`
- [ ] `cargo build --release --offline --example graph_paired -p agent-memory-core 2>&1 | grep -cE "^error"` prints `0`
- [ ] **The measurement itself**: `./target/release/examples/graph_paired /projects/_tmp/c48-corpus --family` prints a `FamilyReport` with a non-zero `total` and all three arm rates, and a verdict line against the gate `lane - null >= 10 points`

## Guardrails

- Do NOT wire a lane, add a config flag, or touch `retrieve_semantic` / `search_with_type` / the MCP tools / REST routes.
- Do NOT change `extract_concepts`, `concept_sequence`, `window_pairs`, the stoplist or the shape filter — the extractor also drives consolidation's Jaccard similarity (opus's explicit instruction, re-plan §(f)).
- Do NOT change the existing three protocols' behaviour; they are the evidence for `C99`/`C100`.
- Do NOT edit existing tests to make the suite pass.
- Do NOT commit. The orchestrator reviews the diff and commits.
- Do NOT report a rate over an empty population as `0.0%` — it is `UNDEFINED`.
- Do NOT weaken the gate. The bar is `+10 points over NULL`, pre-registered here.
