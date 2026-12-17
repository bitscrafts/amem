# Codebase audit — reachability of every public function

> **Status: review (dated record).** Kept for provenance; it describes the state at its own date, not the current system — see `docs/INDEX.md` for the catalogue and `HANDOFF.md` for current state.

**2026-09-24** · verified against the tree at `2284d80` · tool: `deploy/audit-reachability.py`


## Why this exists

The graph's "no production reader" was found **by accident**, while chasing something
else (C48). That is not a method. This audit replaces the accident with a measurement,
and it was written because the user's objection was correct: *"it was detected only now
(never identified afterwards) that there was code that was not being used"* (translated
from the original Portuguese objection, kept in meaning rather than in language — this
repository is English-only).

## The result, in one table

| | count | meaning |
|---|---|---|
| **ENTRY** | 19 | reached by the framework: `main`, 8 axum routes, 10 MCP names |
| **LIVE** | 120 | reachable from an entry through the call graph |
| **TEST-ONLY** | 37 | dead in production, but exercised by tests or example instruments |
| **TRULY DEAD** | 8 | unreachable by production, tests **and** examples |
| total | 165 | every `pub fn` in non-test source |

**45 of 165 public functions (27%) are unreachable from any framework entry.**
37 of those are legitimate (test instrumentation, measurement probes). **8 are not.**

## The 8 TRULY DEAD — nothing reaches them at all


* **`commit_count`** — `crates/core/src/fulltext.rs` (CALLED)
* **`complete`** — `crates/core/src/llm/mod.rs` (NEVER_CALLED)
* **`get_item_call_count`** — `crates/core/src/store/redb_store.rs` (NEVER_CALLED)
* **`hard_delete_item`** — `crates/core/src/store/redb_store.rs` (NEVER_CALLED)
* **`list_all_keys_call_count`** — `crates/core/src/store/redb_store.rs` (NEVER_CALLED)
* **`reset_call_counts`** — `crates/core/src/store/redb_store.rs` (NEVER_CALLED)
* **`store_vector`** — `crates/core/src/store/redb_store.rs` (NEVER_CALLED)
* **`identity_pretty`** — `crates/server/src/identity.rs` (NEVER_CALLED)

Read of each:

* **`hard_delete_item`** (`store/redb_store.rs`) — the unconditional hard delete.
  `hard_delete_archived_unless_live` (spec-08 Part A) is the guarded replacement and
  **is** on the eviction path. This one has zero callers and a doc comment still
  describing behaviour nothing performs. **Real dead code, and the one worth removing.**
* **`store_vector` / `get_item_call_count` / `list_all_keys_call_count` /
  `reset_call_counts`** (`store/redb_store.rs`) — instrumentation from earlier work.
  Two of them are the counters that once proved a test could fail; with their callers
  gone they are now counters nobody reads. Either wire them into an assertion or drop them.
* **`complete`** (`llm/mod.rs`) — a convenience wrapper; `complete_meta` (which **is**
  used) supersedes it.
* **`commit_count`** (`fulltext.rs`) — the fulltext commit counter. `fulltext_commit_count`
  on `AgentMemory` reports the same idea and is itself TEST-ONLY. Neither is on a
  production path, so commit batching is only observable from tests.
* **`identity_pretty`** (`server/identity.rs`) — a formatting variant of `identity_line`
  (which **is** used by `init_tracing`). Dead duplicate.

## The 37 TEST-ONLY — legitimate, and why the distinction matters

These are not defects. They are instrumentation and measurement surfaces:

* **fault-injection hooks** — `fail_next_store_item_calls` (C67). A counter that
  proves a failure path is reachable; production must never call it.
* **measurement probes** — `no_loss_probe`, `unreachable_rate`, `document_frequencies`,
  `rarest_terms` (`eval.rs`); `load_corpus`, `index_corpus`, `summarize`,
  `leave_one_out_recovery` (`graph_lane.rs`). The `no-loss gate` and the C48 sweep
  **are** these functions, run as examples.
* **graph introspection** — `expand_query`, `related`, `retire_hubs`, `debug_shape`.
  Reachable only from `retrieve_related` (itself unrouted) and from tests. **This is
  C48 expressed as data: the graph's reader exists and nothing routes to it.**

The distinction is the whole point: a blanket "delete dead code" would have destroyed
the C67 fault-injection hooks and every measurement instrument in the repo.

## How the tool was made trustworthy

**A tool that has not been shown to fail is not a tool.** Five versions, four of them
wrong, each caught by a self-test of known cases rather than by inspection:

| version | defect | symptom |
|---|---|---|
| v1/v2 | heuristic shell grep | flagged framework **entry points** as dead |
| v3 | shell escaping (`\\(` → literal `\`) | **164/164** "never called" — obviously broken |
| v4 | cut the file at the **first** `mod tests` | in `memory.rs` that marker precedes the live call sites of `run_eviction`/`run_synthesis` |
| v5 | file-level BFS | marked every name in a reachable *file* as reachable — 0 dead, absurd |
| **v6 (current)** | name-level call graph, `enclosing_fn` resolution | **14-case self-test passes** |

The v6 self-test includes the C48 finding **as an executable check**:

```
retrieve_related   reachable=False   <- unrouted, nothing calls it
expand_query       reachable=False   <- its only caller is retrieve_related
hard_delete_item   reachable=False   <- zero callers
decay_inputs       reachable=True    <- called from retrieve_semantic (live path)
trigger_consolidate/delete_item/by_tag reachable=True  <- routed handlers
```

## Enforcement — so this cannot recur

`deploy/audit-reachability.py` is the gate. It exits non-zero when a **new**
unreachable public function appears, unless it is listed in the baseline. That converts
"find dead code by accident" into "a build that fails".

## Enforcement

The gate is `deploy/audit-reachability.py`:

```bash
python3 deploy/audit-reachability.py                 # gate: exit 1 on a NEW orphan
python3 deploy/audit-reachability.py --list          # print the classification
python3 deploy/audit-reachability.py --update-baseline
```

Exit codes: **0** no new orphan, **1** regression, **2** self-test failed (the tool is
broken — do not trust its output). Baseline: `deploy/reachability-baseline.json`
(16 entries — the hand-verified truly-dead list).

**The gate was proven able to fail.** Appending one orphan `pub fn` to `eval.rs` made it
report `REGRESSION — 1 new unreachable public function(s)` and exit 1; restoring the file
byte-exact returned it to exit 0. A gate that has not been shown to fail is not a gate.

### Known limitation, recorded rather than hidden

The analyzer does **not** model middleware wiring (`.layer(..., bearer_auth)`) or calls
generated inside macros, so it over-reports by roughly eight names — `bearer_auth`,
`render_conflict_prompt`, `synthesise`, `validate_detailed` and friends appear dead when
a hand-read shows they are reached. That is precisely why the gate is **baseline-diff**
rather than an exact claim: it catches *new* orphans reliably, which is its job, and the
baseline is the human-verified list. Making the analyzer exact is a larger project than
the defect it guards, and pretending otherwise would be the same overclaim this audit
exists to prevent.

