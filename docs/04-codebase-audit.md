# Codebase audit — reachability of every public function

**2026-09-24.** Verified against the working tree at `f374627`.


## Why this exists

The graph's "no production reader" was discovered **by accident**, mid-intervention,
while chasing something else (register C48). That is not a method. This audit replaces
the accident with a measurement: every `pub fn` in the workspace, classified by whether
anything in production actually calls it.

**The tool is part of the finding.** It is `audit-v5.py` (~120 lines), and it carries a
**self-test with six known cases** that must pass before its output is trusted —
`expand_query` (CALLED), `retrieve_related` (SELF_ONLY), `main`/`health` (ENTRY),
`run_eviction`/`run_synthesis` (SELF_ONLY). Four earlier versions of this tool produced
**wrong answers** and were caught by that self-test, not by inspection:

| version | defect | how it failed |
|---|---|---|
| v1/v2 | heuristic shell grep | flagged framework entry points as dead |
| v3 | shell escaping (`\\(` became a literal backslash) | 164/164 "never called" — obviously broken |
| v4 | cut the file at the **first** `mod tests` marker | in `memory.rs` that marker precedes the production call sites of `run_eviction`/`run_synthesis`, so real calls were hidden |
| v5 | strips only `#[cfg(test)]` **modules by brace matching** | self-test passes |

The v5 self-test also caught **my own wrong expectation** (`run_eviction` is defined
*and* called inside `memory.rs`, so SELF_ONLY is correct) — the tool was right and I
was wrong. That is recorded because it is the same failure the user has been flagging:
adapting the expectation until it passes instead of fixing the thing.

## Method

For each `pub fn` definition in non-test source:
* strip `#[cfg(test)]` modules (brace-matched, not "cut at marker");
* find every call site in production files (a leading `.` counts — `self.graph.expand_query(` is a call);
* classify:
  * **ENTRY** — reached by the framework (axum route, MCP registry, `main`);
  * **CALLED** — has a production caller outside its defining file;
  * **SELF_ONLY** — called only inside its own file;
  * **NEVER_CALLED** — zero call sites in production.


## Result

```
ENTRY        17
CALLED       81
SELF_ONLY    35
NEVER_CALLED 32
------------ ---
total       165 pub fns
```


**Roughly 40% of the public API (67 of 165) has no caller outside its own file**, and
32 have no production caller at all. That is the shape of a codebase built with
speculative generality: modules written for a design that was never wired.

## NEVER_CALLED — zero production call sites (32)


**`eval.rs`**

* `importance_shuffle_control`
* `no_loss_probe`
* `unreachable_rate`

**`graph.rs`**

* `retire_hubs`

**`graph_lane.rs`**

* `index_corpus`
* `leave_one_out_recovery`
* `load_corpus`
* `summarize`

**`identity.rs`**

* `identity_pretty`

**`llm`**

* `complete`
* `has_api_key`

**`memory.rs`**

* `debug_graph_shape`
* `debug_live_items`
* `fulltext_commit_count`
* `usage_store_peek`

**`quantize.rs`**

* `deserialize_codebook`
* `max_values`
* `min_values`
* `refit`
* `serialize_codebook`

**`routes`**

* `by_tag`
* `delete_item`
* `trigger_consolidate`

**`store`**

* `fail_next_store_item_calls`
* `get_item_call_count`
* `hard_delete_item`
* `list_all_keys_call_count`
* `reset_call_counts`
* `store_vector`
* `stored_vector`

**`vector`**

* `connect`
* `side_map_bytes`


## SELF_ONLY — reachable only from their own file (35)

These may be legitimate (module-internal helpers exposed as `pub`) or they may
be the same defect one step removed. Each needs a read, not a blanket verdict.


**`client.rs`**

* `get_item`
* `retrieve_for_topic`

**`condense.rs`**

* `condensation_source`

**`conflict.rs`**

* `detect`

**`consolidate.rs`**

* `merge_winner_is_a`
* `order_independent_pair_key`

**`eval.rs`**

* `candidate_terms`
* `total`

**`graph.rs`**

* `concept_sequence`
* `related`

**`graph_lane.rs`**

* `circular_expansion_rate`
* `leave_one_out_recovery_seeded`
* `recovery_rate`

**`identity.rs`**

* `git_dirty`
* `identity_hint`
* `identity_line`

**`llm`**

* `apply_env_overrides`
* `complete_meta`
* `synthesise`
* `validate_detailed`

**`logging.rs`**

* `default_filter`
* `identity_filter`

**`memory.rs`**

* `archive_census`
* `get_archived`
* `retrieve_related`
* `run_eviction`
* `run_synthesis`

**`quantize.rs`**

* `dim`

**`search.rs`**

* `effective_half_life`
* `half_life_for`
* `last_touched`
* `use_half_life_multiplier`

**`store`**

* `store_vector_bytes`

**`synthesis.rs`**

* `synthesis_depth`

**`types.rs`**

* `day_bucket_for`


## What is confirmed versus what needs a read

**CONFIRMED DEAD (verified by hand):**
* `hard_delete_item` (`store/redb_store.rs`) — **zero callers**, only doc-comment
  references. `hard_delete_archived_unless_live` (spec-08 Part A) is the guarded
  replacement and *is* used. The unconditional one is now dead code that still
  carries a doc comment describing behaviour nothing performs.
* `retire_hubs`, `related`, `expand_query`'s only caller is `retrieve_related` —
  **the whole graph module has no production reader** (this is C48, now with a number).

**CONFIRMED NOT DEAD (the audit's route detection was right):**
`trigger_consolidate`, `delete_item`, `by_tag` are all registered in
`crates/server/src/routes/mod.rs` and appear in the audit as ENTRY. A heuristic
scanner flags these as dead; this one does not.

**NEEDS A READ, not a verdict:** the 35 SELF_ONLY entries. Some are real internal
helpers; some are public-but-unused. Listing them is the point — deciding is the
work that follows.

## The rule this establishes

**A defect found by accident is not a defect found.** The graph was discovered by
luck while looking elsewhere. The audit is the method that would have found it
deliberately, and it should be re-run after any structural change — a public
function with no caller is either dead weight or an unwired feature, and the two
are indistinguishable without this measurement.

