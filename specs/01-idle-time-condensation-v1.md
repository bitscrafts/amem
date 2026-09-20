# amem — spec-01: idle-time condensation v1

- **Project**: `/projects/amem`
- **Priority**: memory only ever decays — nothing re-ranks what normal tasks deposit, so task start gets worse over time, not better.
- **Status**: SPECIFIED — not yet dispatched · *(lifecycle: SPECIFIED → IN PROGRESS on dispatch → IMPLEMENTED — awaiting review → DONE after the orchestrator commits and updates HANDOFF.md)*
- **Source**: audit 2026-09-19 + user directive ("improve memory when the agents were not working … a job condensing the memory with a better importance")
- **Depends-On**: none

---

## Verified Premises

Every claim below was checked by reading the code on 2026-09-19 before writing this spec.

- `agent-memory-core/src/conflict.rs:38-64` — `ConflictDetector::detect` returns true when the concept sets share **>= 1** element AND exactly one content string contains **anywhere** a cue from the 12-entry `NEGATION_CUES` list (XOR). There is no Jaccard gate, no negation window, and no candidate cap anywhere in the file.
- `agent-memory-core/src/consolidate.rs:814-830` — every lexical conflict pair from `detector.scan(items)` is pushed into `lexical_conflict_candidates`, which at `:832-843` is merged into `all_llm_candidates` and handed to `enh.validate_conflicts(...)` at `:855-869`. Confirmed: the loose detector's output goes straight to the LLM (1 call per pair). This is the token-burn path.
- `agent-memory-core/src/consolidate.rs:875-889` — decay is the **only** thing that happens to importance in a pass: `decayed_importance = importance * temporal_decay_multiplier(timestamp, half_life_days)`; below `decay_floor` the item is archived. Nothing raises importance.
- `agent-memory-core/src/consolidate.rs:613-614` and `:753-755` — the only two writes that can raise importance, both `winner.metadata.importance.max(loser.metadata.importance)` during a merge. Confirmed monotone-decreasing otherwise.
- `agent-memory-core/src/types.rs:168-192` — `Metadata` has exactly `topic`, `related_topics`, `tags`, `scope`, `timestamp`, `importance`. **No kind field, no access count, no last-used timestamp.** No retrieval-hit counter exists anywhere in the workspace (grepped).
- `agent-memory-core/src/search.rs:81` — `temporal_decay_multiplier` = `0.5_f64.powf(age_days / half_life_days)`. `metadata.timestamp` therefore directly drives decay, archival AND query-time ranking.
- `agent-memory-core/src/store/redb_store.rs:132-175` — `store_item_impl` serialises the `MemoryItem` **verbatim** (`bincode::serialize(item)`); it does **not** rewrite `metadata.timestamp`. Re-storing an item with a modified `importance` preserves its age. This is what makes the re-scoring pass safe.
- `agent-memory-core/src/consolidate.rs:486-499` — concepts are already precomputed once per item into `concepts_by_key: HashMap<String, HashSet<String>>` before the pair loops. The recurrence signal needs no new extraction pass.
- `agent-memory-core/src/graph.rs:498-527` — `extract_concepts(content, tags)` tokenises on non-alphanumeric, lowercases, drops tokens shorter than 4 chars and stopwords, then adds `a_b` bigrams. Note the consequences for R2: a negation cue **must be scanned on the raw token stream** (``"not"``/``"no"`` are too short to survive as concepts, and `"never"` is a stopword), and cues must be matched by **word equality**, not substring — the current `contains("not")` matches "nothing", "note", "cannot".
- `agent-memory-core/src/consolidate.rs:104-126` — `ConsolidationReport` carries `conflicts_detected`, `conflicts_false_positive`, `conflicts_validated`, `llm_calls_made`. There is **no** candidate-cap field and no memory re-scored field.
- `agent-memory-server/src/routes/consolidate.rs:73` — `POST /v1/memory/consolidate` is the **sole** trigger. Grepped the whole workspace: no scheduler, no interval, no cron. Two doc comments (`client.rs:16`, `client.rs:417`) refer to a "nightly consolidation cron" that was never built.
- **Pre-existing gate debt (measured 2026-09-19, load-bearing for the Exit Criteria below).** This workspace is **not clean at baseline**: `cargo clippy --workspace --all-targets` emits **29** `warning:` lines (20 of them promoted to errors under `-D warnings`, 16 of those `result_large_err` in `consolidate.rs`), and `cargo fmt --all -- --check` reports **166** `Diff in` hunks across 34 files. Per-file rustfmt debt on the two files this spec touches: `conflict.rs` = 1 hunk, `consolidate.rs` = 13 hunks. Therefore the Exit Criteria below measure clippy and fmt **against these baselines** and require no increase — they must not demand a clean tree, which is a separate backlog and would be unsatisfiable here.

---

## Overview

A memory service's job is to make the *next* task cheaper. Today amem's consolidation pass only ever subtracts: importance is decayed, low-scoring items are archived, near-duplicates are merged, and the single upward force is `max()` between two items being merged. So the store monotonically loses signal, and a fact that keeps proving useful across many tasks is treated no differently from one written once and never touched.

The gap is concrete and measurable. `Metadata` carries no usage signal at all (no access count, no last-used time, no kind), so nothing *can* re-rank. Meanwhile the one place amem does try to add value — conflict detection — burns tokens: the detector flags any pair sharing one concept with a negation cue anywhere in one side, producing **3800 detected conflicts and 0 validated** on a measured dry run (2026-08-19), each pair costing one LLM call.

This spec fixes both, in the order that keeps cost at zero for as long as possible: **first make the detector trustworthy and bounded** (a fixed, cheap number of LLM calls), **then add an importance re-scoring pass that makes no LLM calls at all**.

---

## Requirements

### Functional

- **R1 (negation is a window, not a substring)**: `ConflictDetector::detect` returns false unless a negation cue occurs **as a whole token within 8 tokens of a shared concept**. Cue matching is word equality on the raw (pre-stoplist) token stream. Substring matching is removed.
- **R2 (candidates are gated and capped)**: a pair is a candidate only if it shares **>= 2** concepts AND concept **Jaccard >= 0.15**. `ConflictDetector::scan` returns at most `MAX_CANDIDATES = 200` pairs and reports whether it stopped at the cap.
- **R3 (cap and gating are visible)**: `ConsolidationReport` gains `conflict_candidates_evaluated: usize` and `conflict_candidates_capped: bool`, populated from the scan. Both are exposed in the REST consolidate response.
- **R4 (re-scoring pass)**: a new pure function raises — never lowers — `metadata.importance` for items whose concepts recur across other live items, and re-stores them **without modifying `metadata.timestamp`**.
- **R5 (bounded and idempotent)**: the re-scoring pass raises an item's importance to `max(current, 0.85 * score)` clamped to `[0.0, 1.0]`, and a second consecutive pass over an unchanged corpus changes no item's importance.
- **R6 (report)**: `ConsolidationReport` gains `memories_rescored: usize`. Zero when the pass is disabled.
- **R7 (opt-in)**: re-scoring is controlled by a `ConsolidateOptions::rescore_importance: bool` defaulting to `false`, so existing manual consolidation behaviour is unchanged unless asked for.

### Non-Functional

- **N1**: existing behaviour must not change when `rescore_importance` is `false` — this guards the whole spec.
- **N2**: the re-scoring pass makes **zero** LLM calls and adds no runtime dependency.
- **N3**: `cargo test --workspace` stays green and the clippy/fmt debt does not increase beyond the measured baselines (29 clippy warnings; see Verified Premises). Test count may only go up. The pre-existing clippy/fmt backlog is explicitly **not** this spec's job.
- **N4**: **amem only.** No file outside `/projects/amem` is read or written. Another project's memory implementation was consulted as an *example* of prior art for the constants; nothing is imported, depended upon, or copied as code.

---

## Architecture

```mermaid
flowchart TD
    A["corpus snapshot (existing)"] --> B["concepts_by_key (existing, :486-499)"]
    B --> C["recurrence index: concept -> keys (NEW, O(n))"]
    C --> D["score(ref, fresh_ref, orphan)"]
    D --> E["importance := max(old, 0.85*score)"]
    E --> F["store_item, timestamp UNTOUCHED (verified :132-175)"]
    B --> G["detect(): >=2 concepts + Jaccard>=0.15 + 8-token window"]
    G --> H["scan(): stop at 200, report capped"]
    H --> I["LLM validation (bounded)"]
```

**Key decision — the recurrence signal is computed, not stored.** `Metadata` has no usage field and adding one means a schema migration plus a write on every retrieval. Instead the pass derives evidence from data already present: how many *other live items* share at least one concept (the inverted index is O(n) to build). Rejected: (a) adding an `access_count` column — a migration, a write path on every read, and it would only start paying off weeks later; (b) using graph edge weights — attractive and free, but they are directed co-occurrence between concepts, not per-item recurrence, and mixing them in v1 makes the score harder to reason about. Revisit once the plain version is measured.

**Key decision — re-scoring raises but never lowers, and is capped below 1.0.** Decay already owns subtraction; a pass that could also lower importance would fight it and make the store's state depend on pass ordering. The `0.85` ceiling exists so machine-derived evidence can never outrank a human- or orchestrator-set high importance. Rejected: allowing the pass to demote — it duplicates decay with a worse signal.

**Key decision — the negation fix is a window, and cues are matched as whole tokens.** The 3800/0 measurement is explained almost entirely by `contains()`. A cue within a window of the *shared concept* is the smallest change that keeps the heuristic's original intent ("one side asserts not-X about the same X") while eliminating the false positives. Rejected: deleting the lexical detector and relying only on cosine — it would remove the cheapest conflict signal and change behaviour beyond this spec's scope.

**What this spec is not**: no scheduler, no cron, no summarising/condensation prompt, no per-kind decay ladder, no schema change, no LLM re-scoring. Those are explicitly deferred (v2). The trigger stays the manual `POST /v1/memory/consolidate`.

---

## TDD Contract

| id | test | given | expects |
|----|------|-------|---------|
| R1 | `detect_ignores_negation_far_from_shared_concept` | two items sharing concept `pooling`; the cue `never` is >8 tokens away from it | `false` |
| R1 | `detect_matches_negation_within_window_of_shared_concept` | same concept set; the cue sits immediately before the shared concept | `true` |
| R1 | `detect_does_not_match_cue_as_substring` | one item contains the word `nothing` and no real cue | `false` (today's `contains("not")` makes this `true`) |
| R2 | `detect_requires_two_shared_concepts` | exactly one shared concept, negation in window | `false` |
| R2 | `detect_requires_minimum_jaccard` | two shared concepts but Jaccard below `0.15` | `false` |
| R2 | `scan_stops_at_candidate_cap` | a corpus engineered to produce far more than 200 candidates | `<= 200` returned and capped reported `true` |
| R4 | `rescore_raises_importance_for_recurring_item` | three live items sharing a concept; one of them untouched for a long time with low importance | its `importance` increases |
| R4 | `rescore_does_not_lower_importance` | a recurring item already at `0.9` | unchanged |
| R4 | `rescore_preserves_timestamp` | any item eligible for raising | `metadata.timestamp` byte-identical afterwards |
| R5 | `rescore_is_idempotent` | run the pass twice on an unchanged corpus | second run reports no importance change |
| R7 | `rescore_disabled_by_default` | `ConsolidateOptions::default()`-style call with the flag untouched | `memories_rescored == 0` and no item's importance changes |

**R1 is the acceptance test.** It is the requirement a plausible implementation satisfies in appearance only: the naive fix is to keep `contains()` and merely *count tokens* between the cue and the concept, which still fires on `nothing`/`cannot`/`notebook` because the substring match happens before any token reasoning. **Write that naive version first, watch `detect_does_not_match_cue_as_substring` fail, paste both outputs, then fix it.** Also note `"never"` is a `STOPWORDS` entry and `"not"`/`"no"` are shorter than 4 chars, so a test that extracts the negation word via `extract_concepts` will never see it — the raw token stream is mandatory.

**R5 is the second acceptance test.** Idempotence is the requirement an implementation gets wrong by adding the score to the existing value (`importance += delta`) instead of taking the maximum, which compounds on every pass. The `max` is what makes a nightly schedule safe.

---

## Exit Criteria

- [ ] `cargo test -p agent-memory-core --quiet detect_ignores_negation_far 2>&1 | grep -qE "^test result: ok\. [1-9]"` — R1 window behaviour, non-vacuous (R1)
- [ ] `cargo test -p agent-memory-core --quiet detect_does_not_match_cue_as_substring 2>&1 | grep -qE "^test result: ok\. [1-9]"` — substring match removed (R1)
- [ ] `cargo test -p agent-memory-core --quiet detect_requires_two_shared_concepts 2>&1 | grep -qE "^test result: ok\. [1-9]"` — shared-concept gate (R2)
- [ ] `cargo test -p agent-memory-core --quiet scan_stops_at_candidate_cap 2>&1 | grep -qE "^test result: ok\. [1-9]"` — the cap actually stops generation (R2)
- [ ] `cargo test -p agent-memory-core --quiet rescore_preserves_timestamp 2>&1 | grep -qE "^test result: ok\. [1-9]"` — age is not falsified (R4)
- [ ] `cargo test -p agent-memory-core --quiet rescore_is_idempotent 2>&1 | grep -qE "^test result: ok\. [1-9]"` — compounding ruled out (R5)
- [ ] `cargo test --workspace` — the whole suite, raw one line per binary, unsummed (N3)
- [ ] `test "$(cargo clippy --workspace --all-targets 2>&1 | grep -cE '^warning:')" -le 29` — clippy must not get WORSE than the measured baseline of 29 (N3)
- [ ] `rustfmt --edition 2024 --check agent-memory-core/src/conflict.rs 2>&1 | grep -c '^Diff in' | grep -qx 1` — this file keeps exactly its 1 pre-existing fmt hunk, no more (N3)
- [ ] `test "$(rustfmt --edition 2024 --check agent-memory-core/src/consolidate.rs 2>&1 | grep -c '^Diff in')" -le 13` — no new fmt debt in the main file (N3)
- [ ] `! grep -rn "access_count\|last_used\|last_accessed" agent-memory-core/src/` — no schema field was smuggled in (N1)
- [ ] `git diff --quiet -- specs/01-idle-time-condensation-v1.md` — this spec is untouched (G1)
- [ ] `! git status --porcelain | grep -q "_tmp/"` — no test artefact left behind (G5)

**Prose criteria**:

1. The re-scoring pass makes zero LLM calls: state how this was confirmed (the pass function must not receive, construct, or call the LLM enhancer).
2. Test counts pasted raw, one line per binary, **unsummed**.

---

## Guardrails

- **G1 — do NOT edit this spec.** If it is wrong, STOP and report it.
- **G2 — do NOT commit.** Leave work in the working tree.
- **G3 — do NOT weaken, skip or delete an existing test.** In particular the three consolidation integration tests must keep passing unchanged.
- **G4 — do NOT regenerate a pinned fixture.**
- **G5 — no hardcoded absolute paths.** Test artefacts under `agent-memory-core/_tmp/tests/` via `test_support::tmp_workspace`, never system `/tmp`.
- **G6 — report raw output, never summed totals.**
- **G7 — amem only.** Do NOT read, import, depend on, or copy code from any other project. `crates/orki/` is never imported, referenced, or edited. Do NOT revert the `Cargo.toml` feature choices (`rustls-tls`, `hf-hub-rustls-tls`, `ort-download-binaries`) — the build breaks without them.

### Error handling expectations

- The re-scoring pass must **fail loudly** on a store write error rather than skipping an item silently; a partially-applied pass must be visible in the returned `Result`, not swallowed.
- `conflict_candidates_capped: true` must be surfaced, never silently dropped — a capped scan that looks uncapped is exactly how the next token-burn goes unnoticed.
- Do **not** treat "no concepts extracted" as "no recurrence"; an item with an empty concept set simply scores 0 and keeps its importance. It must not be archived by this pass.

---

## Files to Modify

| File | Change |
|------|--------|
| `agent-memory-core/src/conflict.rs` | window-based `negated()` on raw tokens; `MIN_SHARED_CONCEPTS`, `MIN_CONCEPT_JACCARD`, `NEGATION_WINDOW`, `MAX_CANDIDATES`; gated + capped `scan` returning the capped flag; unit tests (R1, R2) |
| `agent-memory-core/src/consolidate.rs` | `rescore_importance` option; the O(n) recurrence index + scoring pass; `memories_rescored`, `conflict_candidates_evaluated`, `conflict_candidates_capped` in `ConsolidationReport` (R3, R4, R5, R6, R7) |
| `agent-memory-core/tests/integration_consolidate.rs` | integration test for the re-scoring pass end-to-end (R4, R5) |
| `agent-memory-server/src/routes/consolidate.rs` | expose the three new report fields (R3, R6) |
| `agent-memory-mcp/src/tools.rs` | include the new fields in the consolidate tool's summary if it enumerates report fields (R3) |

**Not modified**: `tokenize`/`extract_concepts` semantics, the decay formula, `store_item_impl`, any redb schema/table, `crates/orki/`, `Cargo.toml` features, `specs/`.
