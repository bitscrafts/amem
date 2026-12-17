# amem — spec-27: relations as retrieval targets
#: depends=- status=running block=-

- **Project**: `/projects/amem`
- **Priority**: relations are display-only today. 37 of the last 80 pre-2026-09-29 firings carried entities
  but zero relations, and only 35/80 carried any relation. This spec makes relations matchable, so they can
  surface items on their own.
- **Status**: IN PROGRESS — dispatched 20261004T040844Z · *(lifecycle: SPECIFIED → IN PROGRESS
  on dispatch → IMPLEMENTED — awaiting review → DONE after the orchestrator
  commits and updates HANDOFF.md)*
- **Source**: docs/04-development/2026-09-29-graph-production-readiness-and-graphrag-comparison.md §1 (row 3), §4 (item 4) (2026-09-29)
- **Executor**: claude+sonnet (implement §Requirements exactly; do NOT commit; do NOT edit this spec)
- **Measured baseline**: G5 order-averaged +0.375 (40 questions) vs bar +0.50
- **Depends-On**: **spec-26 must be DONE.** This spec reuses:
  - `LaneConfig`, `LaneStats` and `GraphLaneItem`'s `hop`/`seed_count`/`path` labels
  - `DEFAULT_HOPS`, as decided there
  - the `--graph-arm` flag
  - `build_lane_material`
  - `specs/checks/g5-arm-run.sh` and `specs/checks/g5-arm-verdict.py`
  - the test-local `one_hop_reference()` helper in `graph_retrieval.rs`'s test module

  If any of these is absent, STOP and report: do not re-create them here.
- **Split recommendation**: two passes. Part A = R1–R8 (code, hook, replay; no judge calls). Part B =
  R9–R10 (judge one arm, apply the frozen default rule), about 35 minutes of judge calls.

> **Current order-averaged G5: `+0.375` on 40 questions (11W/3L/22T on the 36-question CLEAN population;
> base 8.153 → graph 8.528). The frozen bar to change the query path is `+0.50`.**

---

## Verified Premises

Each premise is labelled CONFIRMED (read or run by the author on 2026-09-29, with `file:line`) or INFERRED.

- **CONFIRMED** `crates/core/src/entity_graph.rs:79-92`: `RelationRecord { source, target, description,
  strength, items }`. `items` is documented as *"Item keys providing this relation, sorted. Evidence, not
  decoration"*. A relation is therefore **already a path to items**, and this spec makes it matchable.
- **CONFIRMED** `entity_graph.rs:86-88, 202-205`: `strength` is *"in [0.0, 1.0]; when the same pair is seen
  again the maximum is kept"*. It is a max-kept extraction value, not a calibrated probability.
- **CONFIRMED (run)**: over 14370 extracted relations in `/projects/_tmp/entity-cache.jsonl`, `strength` is
  0.8 in 38.1% and 0.9 in 37.5% of them, and 1.0 in 5.9%. It is saturated and carries almost no ranking
  signal.
- **CONFIRMED** `entity_graph.rs:233-241`: `GraphBuilder::finish` attaches `items` to every kept relation.
- **CONFIRMED (run)**: in the real graph, items per relation average 1.00, and **0 relations have zero
  items**. A zero-item relation therefore cannot arise from `GraphBuilder`, so its test must construct one
  by mutation, exactly as the existing `an_entity_with_no_items_contributes_nothing` does
  (`graph_retrieval.rs:199-219`).
- **INFERRED**: the case that *does* occur in production is a relation whose items have **all been archived
  or evicted**. `get_item` returns `None` for them, as `memory.rs:1010-1013` already handles for entity
  items. This spec counts that case separately.
- **CONFIRMED** `crates/core/src/entity_reader.rs:209-224`: the reader returns relations **only when both
  endpoints are among the ≤ `max_entities` selected entities**. The graph-context route passes `k=6` as
  `max_entities` (`routes/graph_context.rs:75`, `memory.rs:967-971`), and the hook calls it with `k=6`.
  This is why most firings carried zero relations. Relations are never matched **by their own text**.
- **CONFIRMED** `crates/core/src/graph_retrieval.rs:66-76`: the lane reads only `c.entity.items`, and
  `relations` is passed through unused.
- **CONFIRMED (run) — the baseline, reproduced by the SAME method.** The certification doc
  (`docs/04-development/2026-09-28-graph-consumption-certification.md:45`) counted `graph=<e>e/<r>r` in
  `~/.hermes/state/amem-access.log`. Taking the **last 80 firings dated before 2026-09-29** (first
  `2026-09-28T03:46:08Z`, last `2026-09-28T21:54:17Z`):

  | firings | count |
  |---|---|
  | no graph block (`0e`) | 8 |
  | entities but **zero relations** | **37 (46.25%)** |
  | **≥1 relation** | **35 (43.8%)** |

  **The brief's "54% carry ≥1 relation" is `100% − 46%`, which counts the 8 no-graph firings as
  relation-carrying. The correct baseline share is 43.8%.**
  - *(Graph-bearing count: 72 here vs 71 in the doc — a one-firing difference; the 37 matches exactly.)*
- **CONFIRMED (run) — the SAME method is currently BROKEN for new firings.** Since the 2026-09-28 fix #4,
  the hook builds its block from `/graph-lane`, but it sets `N_ENTS`/`N_RELS` **only** on the
  `graph-context` fallback path (`deploy/hermes/agent-memory-pre.sh:431-432, 471`). On 2026-09-29,
  **56 of 58** firings that injected a graph block logged `graph=0e/0r`. A post-deploy measurement by the
  same method is impossible until the counters are fixed (R6).
- **CONFIRMED** `diff -q deploy/hermes/agent-memory-pre.sh ~/.hermes/hooks/agent-memory-pre.sh`: they are
  identical, so the repo copy is what is deployed.
- **CONFIRMED** the access log's `q=` field is truncated to 70 characters (`agent-memory-pre.sh:50`). A
  replay of logged queries therefore uses truncated queries, for both arms equally.
- **CONFIRMED (run, Python emulation over the same 80 truncated queries; INFERRED for the Rust
  implementation)**:

  | matching rule | logged queries matching ≥1 relation | median matches | off-topic queries matching (R8 list) |
  |---|---|---|---|
  | `min_terms = 1` | **80/80** | 289 | **9/10**, e.g. "how many moons does jupiter have" → 73 relations |
  | `min_terms = 2`, df-cap 2% | **63/80 (78.8%)** | 3 | **0/10** |
  | `min_terms = 3` | 9/80 | — | — |

  `min_terms = 1` is the "does it to everything" failure. `min_terms = 2` with a df cap is discriminating.
- **CONFIRMED (run)**: an emulation of the *old* method (reader, `max_entities = 6`) replayed on truncated
  queries is **not** the log's number. Over a 95-firing window it gave 73/95 zero-relation, against 51/95 in
  the log. The replay baseline must therefore be reported separately and never substituted for the log
  figure.
- **CONFIRMED** `crates/core/src/grade_gate.rs:64-98`: the G5 graph arm is built from the reader, not the
  lane. See spec-26's Verified Premises: a new arm's inputs must be dumped.
- **CONFIRMED** `specs/checks/17-order-parity.py:259`: the verdict path is hard-coded. `g5-arm-run.sh`
  (spec-26) protects the baseline, whose sha256 is
  `6f2d00f98294692f6225bcb42adf85b85ec6ea9be95ce3e3a3b7eca6dec45f7e`.

---

## Overview

The lane matches **entities** and returns their items. Relations — the typed, described edges — are shown
only when both endpoints happen to be among the selected entities, and are never matched by their own text.

A query like "why did the rollback break the cron" names neither entity. It describes the
**relationship**, so it cannot reach the item the relation was extracted from.

The measured symptom: in the last 80 firings before 2026-09-29, **37 (46.25%)** injected entities with
**zero relations**, and only **35 (43.8%)** carried any relation at all. The relations carry the part the
items do not; the certification doc's diagnosis was that the block was filled with entity names the items
already contained.

**Which LightRAG half this adds.** LightRAG (arXiv:2410.05779) fuses two halves:
- **low-level:** query → entity → neighbours
- **high-level:** query → relation/theme keys

Its ablation found that dropping the high-level half hurts broad queries, and dropping the low-level half
hurts entity precision.

**This spec adds the high-level (relation) half to the lane.** It must **not degrade the low-level
(entity) half**:
- every entity-lane candidate must remain a candidate (a structural test);
- the relation arm's measured G5 must not fall more than 0.10 below the entity-only lane arm's (a
  measured guard).

**The honest expectation is modest.** LightRAG's own win rate drops from 72% to **48%** once evaluation
bias is corrected. GraphRAG-Bench (arXiv:2506.05690) finds graph retrieval "frequently underperforms
vanilla RAG", with only +4.5% reasoning depth at 2.3× latency. G5 is a fact-lookup set, the regime where
the literature expects little.

The implementer should expect a near-threshold number. **If the measurement fails the bar, the honest
outcome is to NOT ship the lane and report the number — a measured negative is a result; an unmeasured
lane is not.** For this spec, "not shipping" means `DEFAULT_RELATION_TARGETS` stays `false`, so the served
lane is byte-for-byte spec-26's. Relation matching remains an explicit opt-in (`relations=true`).

---

## Requirements

### Functional

- **R1 (relation matching, pure)**: add to `graph_retrieval.rs` a function
  `pub fn match_relations(query, relations, cfg: &LaneConfig) -> (Vec<MatchedRelation>, RelationMatchStats)`.

  **Terms.** Use `entity_reader::query_terms(query, ReaderConfig::default().stopwords)`.

  **Relation document frequency.** A term's relation-df is the number of relations whose **match text**
  contains it as a token. The match text is the token set of `normalise(description)`, plus the endpoint
  keys `source` and `target` (both already normalised), plus the tokens of those keys. Tokenise as
  `token_contains` does.

  **Common terms.** Terms with `df > relation_max_term_df_share × relations.len()` are dropped. Each one
  adds 1 to `common_terms_ignored`.

  **Match rule.** A relation **matches** iff at least `relation_min_terms` distinct surviving terms are in
  its match text.

  **Ranking.** Matches are ranked by `(matched term count desc, items.len() desc, edge_id asc)` and
  truncated to `max_relations`. Each one dropped adds 1 to `relations_capped`.

  **New `LaneConfig` fields** (spec-26 struct):

  | field | default |
  |---|---|
  | `relation_targets: bool` | `DEFAULT_RELATION_TARGETS` |
  | `relation_min_terms: usize` | 2 |
  | `relation_max_term_df_share: f64` | 0.02 |
  | `max_relations: usize` | 10 |

  Also add `pub const DEFAULT_RELATION_TARGETS: bool = false;`, which is changed only by R10.

  **Output struct.** `MatchedRelation { source, target, description, matched_terms: Vec<String>,
  evidence_items: Vec<String> }`.

- **R2 (a relation is a path to items)**: when `relation_targets` is true, `graph_lane_items_with` also
  unions the `items` of every matched relation.
  - **New `GraphLaneItem` fields** (and the same on `GraphLaneRetrieved`):
    - `pub via_relations: Vec<String>`: rendered `"{source} -> {target}: {description}"` for each matched
      relation whose `items` contain the key, in match rank order.
    - `pub relation_count: usize`: the length of `via_relations`.
  - **Relation-only items** have `hop = 1`, `seed_count = 0`, `path = []`, and `matched_entities = []`.
  - **Entity-found items** that a matched relation also cites get the same labels. This enrichment is
    wanted: it puts relation text next to the item.
  - **Ranking** becomes `(seed_count + relation_count desc, hop asc, entity_count desc, key asc)`, and the
    same key comes first in `rank_retrieved`.

  With `relation_targets = false`, `match_relations` is **not called**, every new field is empty or 0, and
  output equals spec-26's exactly.

- **R3 (zero evidence is skipped and counted, never returned as "no match")**:
  - A matched relation with `items.is_empty()` is excluded from `MatchedRelation` output and from the
    union. It adds 1 to `zero_evidence_skipped`.
  - In `AgentMemory::graph_lane_retrieve_with`, a matched relation **none** of whose items resolves via
    `get_item` is removed from the returned `relations` list. It adds 1 to `no_live_evidence`.
  - These counters live in `RelationMatchStats { terms, common_terms_ignored, relations_matched,
    relations_capped, zero_evidence_skipped, no_live_evidence }`. It is nested as `LaneStats::relations`.

- **R4 (`strength` is never a gate or a rank key)**: nothing in `match_relations` or the lane ranking reads
  `strength`. It is not added to any new output field. Reason: it is a max-kept LLM extraction value,
  saturated at 0.8–0.9, not a confidence. Any future use must say so explicitly in its own spec.

- **R5 (route + MCP)**: `GET /v1/memory/{topic}/graph-lane` and the `graph_lane` MCP tool accept an
  optional `relations` boolean, defaulting to `DEFAULT_RELATION_TARGETS`.
  - Items carry `via_relations` and `relation_count`.
  - The response carries a top-level `relations` array. Each element is `{source, target, description,
    matched_terms, evidence_items: <count>}`, and the array is empty when off.
  - `stats.relations` carries every `RelationMatchStats` field.
  - `strength` is not emitted in these new fields.

- **R6 (the hook's counters stay correct, and are PROVED by a harness) — `deploy/hermes/agent-memory-pre.sh`,
  repo copy only. AMENDED 2026-10-04: the counters were already fixed by C139, so this is now a HARNESS + PROOF
  requirement, not an implementation one.**
  - **SUPERSEDED PREMISE, recorded rather than deleted.** This requirement was written when the counters were
    dead on the lane path (56/58 firings logged `0e/0r` on 2026-09-29). **Commit `0d5b255` (C139, 2026-10-03)
    already fixed them, and that commit post-dates this spec.** Verified on the live artefact 2026-10-04:
    the access log reports `graph=8e/2r` (real), with `N_ENTS` = distinct `matched_entities` across the lane's
    returned items and `N_RELS` = `(.relations // []) | length` from an **always-fetched** `graph-context` call.
  - **DO NOT re-implement it as originally written.** The original text set `N_RELS` from the LANE response's
    own `.relations`; the hook does not pass `relations=`, so that is always `[]` and the counter would read
    `0r` again while relations were still displayed — re-creating the very defect C139 closed.
  - **What remains is the missing coverage:** no test drives the repo hook and asserts the counters. Build
    `specs/checks/27r-hook-counters.sh` as a stub-server harness proving the CURRENT (C139) behaviour:
    (a) lane path -> the log reports the real `e/r` counts, not `0e/0r`; (b) control: an entity-only payload ->
    `Ne/0r`, NOT `0e/0r` (the dead-counter defect must not come back); (c) fail-open: stub 500 -> the hook
    exits 0. If (and only if) the harness exposes a real gap, fix the hook.
  - **RENDER ORDER — CORRECTED.** The original criterion demanded relations render **before** the first item
    line. That is NOT what ships and NOT what was verified: the live hook renders the lane ITEMS first and the
    relations **after**, under `relations among the above:` — the correct reading order, since the relations
    reference the items above them. Measured on the live hook 2026-10-04 (first item line at offset 401, first
    `- relation:` at 843). The criterion must assert that the relations ARE present and correctly counted,
    **not** that they precede the items.
  - **Rendering.** `LANE_BLOCK` begins with up to 3 lines of the form
    `  - relation: {source} -> {target}  {description[0:90]}`, then the items, keeping each item's existing
    `[via …]` label.
  - **Unchanged.** The hook does **not** pass `relations=`, so it gets `DEFAULT_RELATION_TARGETS`. The cap
    logic, fail-open behaviour, `exclude_keys` and the `graph-context` fallback are unchanged.

- **R7 (the G5 arm)**: `entity_grade --graph-arm lane-rel` dumps materials with
  `relation_targets = true` and `hops = DEFAULT_HOPS`. It records the hop count in the dump stats.
  `graph_material` is:

  ```
  base_material + "\n\nGRAPH RELATIONS:\n"
    + up to 5 lines "- {source} -> {target}: {description} (evidence {n} items)" in match rank order
    + (if none: "(none)\n")
    + the spec-26 lane block exactly as build_lane_material renders it, excluding base keys, k_lane = 4,
      with "; relations {via_relations joined " | "}" appended inside each item's parenthesised label when non-empty
  ```

  The `reader` and `lane-h*` arms stay byte-identical to their spec-26 output.

  `specs/checks/27r-arm-dump.sh` dumps `reader` and `lane-rel` from a fresh `mktemp -d` copy of
  `/projects/_tmp/c48-corpus`, writing `/projects/_tmp/g5-arms/<arm>/inputs.jsonl`. It uses the
  `26h-arms-dump.sh` pattern and asserts, loudly:
  - (a) the `reader` dump `cmp`-matches `/projects/_tmp/eg/g5-inputs.jsonl`;
  - (b) `lane-rel`'s `base_material` equals `reader`'s, question by question;
  - (c) every `lane-rel` `graph_material` starts with its `base_material`;
  - (d) `lane-rel` differs from `lane-h{DEFAULT_HOPS}` on ≥1 question, which proves the switch is live.

  It appends the per-arm stats to `/projects/_tmp/g5-arms/dump-stats.tsv`. Those stats include the mean
  relations in the material and the mean `RelationMatchStats` counters.

- **R8 (the relation-carrying share: frozen target, SAME method plus replay)**:
  `specs/checks/27r-relation-share.py` has three modes.
  - **`--log`** reproduces the baseline **by the same method**. It parses
    `~/.hermes/state/amem-access.log` read-only and takes the last 80 firings dated before 2026-09-29. It
    exits 0 iff it reproduces **no-graph 8 / zero-relation 37 / ≥1 relation 35**. This proves the counting
    rule.
  - **`--replay`** writes those 80 `q=` values to `/projects/_tmp/relation-share/queries.jsonl`.
    1. It runs `entity_grade <store copy> <queries> 0 --relation-share <out.tsv>`, a new no-LLM mode. For
       each query that mode prints `baseline_rels` (`context_for_query` with `max_entities = 6`,
       `relations.len()`, which is the call the hook made then) and `new_rels` (`match_relations` with
       `LaneConfig` defaults and `relation_targets = true`, zero-evidence excluded).
    2. It does the same for the frozen **off-topic control list** below.
    3. It prints both shares raw.
    4. **It exits 0 iff `new_rels > 0` for at least 56/80 logged queries (≥ 70%) AND for at most 1/10
       off-topic queries.**

    The 70% target is frozen here. It sits below the 78.8% emulation to allow for tokenisation
    differences, and far above the 43.8% baseline.

    Off-topic control list (frozen, verbatim):
    1. "recipe for banana bread with walnuts"
    2. "what is the weather in lisbon tomorrow"
    3. "translate good morning into japanese"
    4. "best hiking trails in patagonia"
    5. "how many moons does jupiter have"
    6. "write a haiku about autumn leaves"
    7. "convert 30 celsius to fahrenheit"
    8. "who won the 1998 football world cup"
    9. "explain photosynthesis to a child"
    10. "suggest a name for a golden retriever puppy"
  - **`--after-deploy <ISO-ts>`** applies the `--log` counting rule to the first 80 firings at or after
    `<ISO-ts>`. It exits 0 iff ≥ 60% carry ≥1 relation. **This mode needs the deploy step and a flipped
    default (R10). It is out of the worker's scope.**

- **R9 (measure)**:
  - Judge `lane-rel` with `bash specs/checks/g5-arm-run.sh lane-rel`.
  - The comparison arm is spec-26's `lane-h{DEFAULT_HOPS}`, which must already have a complete
    `verdict.json`. If it is missing, STOP.
  - `specs/checks/27r-default-relations.py` prints the comparison table.

- **R10 (the default is decided by a frozen rule)**. Let `C_rel`/`A_rel` be `lane-rel`'s CLEAN/ALL gains,
  and `C_lane` be the CLEAN gain of `lane-h{DEFAULT_HOPS}`.

  `DEFAULT_RELATION_TARGETS = true` iff **all four** hold:
  - `C_rel ≥ 0.50`
  - `A_rel ≥ 0.50`
  - `C_rel ≥ C_lane − 0.10` (the low-level half is not degraded beyond noise)
  - `27r-relation-share.py --replay` exits 0

  Otherwise it stays `false`. The rule is frozen here.

### Non-Functional

- **N1 (base retrieval untouched)**: `crates/core/src/search.rs` and `crates/server/src/routes/search.rs`
  are unchanged. `/search` stays byte-identical around `/graph-lane?relations=true&hops=3` and around a
  relations query that matches nothing.
- **N2 (no new dependency; no `Cargo.toml` change)**: the replay is an `entity_grade` mode, not a new
  example target.
- **N3 (gates)**: the workspace tests stay green and the count only goes up. clippy (with
  `-D warnings`) and fmt stay at 0, on both default and graph features.
- **N4 (baseline protected)**: the on-record `/projects/_tmp/g5-rerun/verdict.json` sha256 is unchanged,
  and `order-readings.jsonl` stays at 80 lines. `~/.hermes/state/amem-access.log` is only ever read.

---

## Architecture

```mermaid
flowchart TD
    Q["query"] --> T["query_terms (reader's stopwords)"]
    T --> DF["drop terms with relation-df > 2% (counted)"]
    DF --> MR["match_relations: ≥2 terms in description ∪ endpoint keys<br/>skip zero-evidence (counted) · cap 10 (counted)"]
    Q --> EL["spec-26 entity lane (seeds, hops, caps) — UNCHANGED when relations off"]
    MR --> U["union: relation.items ∪ entity candidates<br/>labels: via_relations, relation_count"]
    EL --> U
    U --> RK["rank: (seed_count + relation_count)↓, hop↑, entity_count↓, key↑"]
    RK --> M["graph_lane_retrieve_with: get_item; drop relations with no live evidence (counted)"]
    M --> RT["/graph-lane?relations= · MCP graph_lane{relations} · top-level relations[]"]
    RT --> HK["hook (repo copy): N_RELS/N_ENTS from the lane; relation lines first"]
    U --> G["entity_grade --graph-arm lane-rel → g5-arm-run.sh → verdict"]
    MR --> RS["entity_grade --relation-share → 27r-relation-share.py --replay"]
```

**Key decision: `relation_min_terms = 2` with a 2% relation-df cap.** The emulation (Verified Premises)
measured the alternatives on the real graph.

- *Rejected:* `min_terms = 1`. It matched 80/80 logged queries **and 9/10 off-topic queries**, with a
  median of 289 relations per query. That is a lane that "does it to everything": relation text is
  sentence prose, and any content word hits.
- *Rejected:* `min_terms = 3`. It matched 9/80 queries.
- *Rationale for the df cap:* it removes terms that appear in more than 287 of 14335 relation texts, which
  are too common to discriminate.

**Key decision: endpoint keys are part of the relation's match text.** "What connects X to Y" names both
endpoints, and the relation X→Y is the direct answer even when its description uses other words. Unlike the
reader, the relation matches without both endpoints first winning an entity-selection slot. That is exactly
the reader's 6/12-entity bottleneck that starved relations.

**Key decision: additive score `seed_count + relation_count`.** With relations off, `relation_count = 0`
and the ranking reduces to spec-26's exactly, which is the control.

- *Rejected:* ranking relation-sourced items after all entity items. They then never reach the
  `k = 4`/`k_lane = 4` slots, and the arm measures nothing.
- *Rejected:* ranking them strictly first. That degrades the low-level half by construction.
- *Honesty:* the additive score *can* push an entity-only item out of the top k. This is why the
  degradation guard is measured (R10), and not only asserted structurally.

**Key decision: `strength` is excluded (R4).** It is not a probability, and treating it as one would put a
saturated, uncalibrated number in a gate.

**Key decision: fix the measurement instrument before claiming the metric.** The hook's `N_RELS` has been
dead on the lane path since fix #4 (56/58 graph-bearing firings logged `0e/0r` on 2026-09-29). Without R6,
no post-deploy number could be measured by the same method.

- *Rejected:* redefining the metric to something computable today. That is what the replay is for, and it
  is reported **alongside** the log method, never as a substitute.

**What this spec is not:**
- Not multi-hop (spec-26 owns it; this spec rides on `DEFAULT_HOPS`).
- Not communities (spec-25).
- Not a change to `entity_reader.rs`: the `graph-context` route and its relations stay as they are.
- Not a deploy: the hook change is to the repo copy, and deployment is the orchestrator's step.
- Not a change to `17-order-parity.py`.

---

## TDD Contract

Core tests live in `graph_retrieval.rs`; server tests in `integration_graph_lane_surface.rs`; the MCP test
in `crates/mcp/tests/graph_lane_hops.rs` (created by spec-26). All new test names start with `relmatch_`.

| id | test | given | expects |
|----|------|-------|---------|
| R2 | `relmatch_relation_text_surfaces_an_item_no_entity_reaches` | A (item/a, "alpha service"), B (item/b, "beta service"); item/r adds **only** relation A→B "deploy rollback broke the cron schedule"; query "rollback cron" | relations on: item/r returned, `relation_count == 1`, `via_relations[0]` contains "rollback", `matched_entities == []`. Relations off: empty |
| R1-CONTROL a | `relmatch_single_term_does_not_match` | same graph; query "rollback" | no relation matched (`relations_matched == 0`). **Catches `min_terms = 1`, the "does it to everything" failure (9/10 off-topic in the emulation).** |
| R1-CONTROL b | `relmatch_common_term_is_ignored_and_counted` | 100 relations all containing "service" plus one relation "service rollback"; query "service rollback" | "service" dropped (`common_terms_ignored == 1`), so the query has 1 surviving term and no match |
| R1-ENDPOINTS | `relmatch_endpoint_keys_match_what_connects_x_to_y` | relation pi→ollama "uses as provider"; query "pi ollama" | that relation is matched on its endpoint keys alone |
| R3 | `relmatch_zero_evidence_relation_is_skipped_and_counted` | matched relation with `items` cleared by mutation | absent from output; `zero_evidence_skipped == 1`; not an error |
| R3-STORE | `relmatch_relation_with_no_live_items_is_dropped_and_counted` (server test) | seeded store; a relation whose only item key was never stored | `relations` excludes it; `stats.relations.no_live_evidence == 1` |
| R2-OFF | `relmatch_off_is_identical_to_the_one_hop_reference` | relation-rich fixture; hops=1; `relation_targets = false` | equals spec-26's test-local `one_hop_reference()`, field for field |
| R2-SUPERSET | `relmatch_entity_candidates_survive_when_relations_on` | relation-rich fixture; several queries | the candidate key set with relations on ⊇ the set with relations off. **The structural low-level guard.** |
| R4 | `relmatch_strength_is_not_used` | two matched relations identical but for `strength`; `max_relations = 1` | output identical after swapping the strengths |
| N2 | `relmatch_deterministic_under_input_permutation` | the same records, relations reversed | identical matches, items and stats |
| R5 | `relmatch_route_returns_relations_and_labels_only_when_asked` | server fixture; `/graph-lane?q=…` without `relations`, then with `relations=true` | without: `relations == []` and no `via_relations` content; with: non-empty `relations`, labelled items, `stats.relations` present |
| N1 | `relmatch_relations_on_never_changes_base_search_results` | `/search` → `/graph-lane?q=pi&relations=true&hops=3` → `/search` | bytes identical and non-empty |
| N1-CONTROL | `relmatch_unmatched_relations_query_never_changes_base_search_results` | `/graph-lane?q=zzzz%20qqqq&relations=true` in between | lane `"empty"`, `relations == []`, `/search` bytes identical |
| R5-MCP | `relmatch_graph_lane_tool_relations_opt_in` | MCP tool with `relations: true` and `false` | `relations` array populated only when true |
| R6 | `specs/checks/27r-hook-counters.sh` (stub-server harness, as in `15-hook-injection-shape.sh`, but driving **`deploy/hermes/agent-memory-pre.sh`**) | stub `/graph-lane` returns 2 items (matched_entities {X, Y}) and 3 relations | access log line `graph=2e/3r`; injected text carries the 3 `relation:` lines (rendered after the items, under `relations among the above:`) |
| R6-CONTROL | same script, case 2 | stub `/graph-lane` returns 2 items and `relations: []` | log `graph=2e/0r`, **not** `0e/0r` (the dead-counter defect); no `relation:` lines |
| R6-FAILOPEN | same script, case 3 | stub `/graph-lane` returns 500 | output as today (fallback path); the hook exits 0 |

**R1-CONTROL a is the acceptance test.** The plausible wrong implementation matches a relation on **any**
query term. It passes R2 (the positive case) and R2-OFF, and it pushes the replayed share to 80/80, which
looks like success, while matching 9 of 10 off-topic queries.

The implementer must:
1. **Write the wrong version first.** Set `relation_min_terms` to 1 in `LaneConfig::default()`.
2. **Run `relmatch_single_term_does_not_match`, and `27r-relation-share.py --replay`, and watch both fail.**
   The replay's failure is the off-topic clause.
3. **Restore 2, re-run both, and paste all four outputs.**

**R6-CONTROL is the second one to watch.** Fixing `N_RELS` without `N_ENTS` would pass R6 on a stub that
returns relations, and leave the entity counter dead.

---

## Exit Criteria

**Part A — code, hook and replay (no judge calls):**

- [ ] `cargo test -p agent-memory-core --features entity-graph --lib relmatch_ 2>&1 | grep -qE "^test result: ok\. [1-9]"` — matching, controls, zero-evidence, off-equals-reference, superset, strength, determinism (R1–R4, N2)
- [ ] `cargo test -p agent-memory-server --features entity-graph,llm --test integration_graph_lane_surface relmatch_ 2>&1 | grep -qE "^test result: ok\. [1-9]"` — route labels, no-live-evidence counter, base byte-identity plus control (R3, R5, N1)
- [ ] `cargo test -p agent-memory-mcp --features entity-graph --test graph_lane_hops relmatch_ 2>&1 | grep -qE "^test result: ok\. [1-9]"` — MCP opt-in (R5)
- [ ] `bash specs/checks/27r-hook-counters.sh` — the repo hook logs real `e/r` counts on the lane path (C139 behaviour, proved by harness: lane / entity-only control / fail-open), and the injected block carries the `relation:` lines; control and fail-open cases pass (R6)
- [ ] `python3 specs/checks/27r-relation-share.py --log` — the SAME log method reproduces 8 / 37 / 35 on the frozen 80-firing window (R8)
- [ ] `python3 specs/checks/27r-relation-share.py --replay` — ≥ 56/80 replayed firings carry ≥1 relation AND ≤ 1/10 off-topic do (R8)
- [ ] `grep -q "pub const DEFAULT_RELATION_TARGETS: bool" crates/core/src/graph_retrieval.rs` — the default is a named constant (R1)
- [ ] `! grep -nE "\.strength" crates/core/src/graph_retrieval.rs` — strength is not read by the lane or the matcher [guard] (R4)
- [ ] `bash specs/checks/24-base-unchanged.sh` — the spec-24 base byte-identity still holds [guard] (N1)
- [ ] `git diff --quiet -- crates/core/src/search.rs crates/server/src/routes/search.rs` — base retrieval untouched [guard] (N1)
- [ ] `git diff --quiet -- specs/checks/17-order-parity.py crates/core/src/entity_reader.rs crates/core/src/entity_graph.rs Cargo.toml crates/core/Cargo.toml crates/server/Cargo.toml crates/mcp/Cargo.toml` — the instrument, the reader and every manifest are untouched [guard] (N2)
- [ ] `cargo test --workspace` — the default-feature suite is green [guard] (N3)
- [ ] `cargo test --workspace --features agent-memory-core/entity-graph,agent-memory-core/llm,agent-memory-server/entity-graph,agent-memory-server/llm,agent-memory-mcp/entity-graph` [guard] — the graph-feature suite is green (N3)
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` — 0 warnings [guard] (N3)
- [ ] `cargo clippy --workspace --all-targets --features agent-memory-core/entity-graph,agent-memory-core/llm,agent-memory-server/entity-graph,agent-memory-server/llm,agent-memory-mcp/entity-graph -- -D warnings` [guard] — 0 warnings on the feature-gated code (N3)
- [ ] `cargo fmt --all -- --check` — formatted [guard] (N3)

**Part B — measurement (judge calls; Part A green first):**

- [ ] `python3 specs/checks/g5-arm-verdict.py --reproduce-baseline` — the shared verdict script still reproduces the record (R9) [guard]
- [ ] `bash specs/checks/26h-arms-dump.sh` — spec-26's arm invariants still hold after this spec's changes (reader byte-identical, append-only materials) (R7) [guard]
- [ ] `bash specs/checks/27r-arm-dump.sh` — lane-rel dumped; reader byte-identical; base identical; append-only; differs from the entity-only lane (R7)
- [ ] `python3 specs/checks/g5-arm-verdict.py --arm lane-rel` — lane-rel judged in both orders, complete (R9)
- [ ] `python3 specs/checks/27r-default-relations.py` — prints the comparison table; exits 0 iff `DEFAULT_RELATION_TARGETS` equals the R10 rule's outcome (R10)
- [ ] `[ "$(sha256sum < /projects/_tmp/g5-rerun/verdict.json | cut -d' ' -f1)" = "6f2d00f98294692f6225bcb42adf85b85ec6ea9be95ce3e3a3b7eca6dec45f7e" ]` — on-record verdict not clobbered [guard] (N4)
- [ ] `[ "$(wc -l < /projects/_tmp/g5-rerun/order-readings.jsonl)" = "80" ]` — on-record readings untouched [guard] (N4)

**Deploy-dependent (OUT OF THE WORKER'S SCOPE; the orchestrator runs it, and only if R10 flipped the
default):**

- [ ] `python3 specs/checks/27r-relation-share.py --after-deploy "$(cat /projects/_tmp/relation-share/deploy-ts)"` — needs the deploy step and 80 post-deploy firings; ≥ 60% carry ≥1 relation by the SAME log method (R8)

`27r-default-relations.py` prints rows for `reader (on record)`, `lane-h{DEFAULT_HOPS}` and `lane-rel`,
with these columns: `C_gain`, `C_W/L/T`, `A_gain`, `A_W/L/T`, `mean_graph_chars`,
`mean_relations_in_material`, `replay_share`, `offtopic_share`. It then prints each R10 clause with its
truth value, and the resulting default.

**Prose criteria** (the worker pastes these raw, never summarised):

1. The raw baseline `verdict.json` (`/projects/_tmp/g5-arms/baseline-verdict.json`), the raw
   `lane-h{DEFAULT_HOPS}/verdict.json`, and the raw `lane-rel/verdict.json`.
2. The relation-carrying share, all raw:
   - `--log` output: 8 / 37 / 35 of 80, i.e. 43.8% carrying ≥1 relation
   - `--replay` output: baseline and new shares, plus the off-topic count
   - the per-query TSV path
3. The `27r-default-relations.py` table, and the R10 clause that decided the default.
4. The R1-CONTROL wrong-version-first outputs (the test and the replay, failing then passing), pasted.
5. The control cases' raw output (R1-CONTROL a/b, R2-OFF, R3, R6-CONTROL, N1-CONTROL), including counter
   values.
6. Test counts pasted raw, one line per binary, **unsummed**.
7. If the default stays `false`, say so in one sentence with `C_rel`. That is a valid outcome.

---

## Guardrails

- **G1 — do NOT edit this spec.** If it is wrong, STOP and report it.
- **G2 — do NOT commit.** Leave work in the working tree.
- **G3 — do NOT weaken, skip or delete an existing test.** Adding the two R2 fields to existing struct
  literals, with empty/0 values, is the only permitted edit.
- **G4 — do NOT regenerate a pinned fixture.** Never write to:
  - `/projects/_tmp/eg/g5-inputs.jsonl`
  - `/projects/_tmp/eval-questions.jsonl`
  - `/projects/_tmp/g5-rerun/*`, except through `g5-arm-run.sh`'s sha-verified move and restore
  - `~/.hermes/state/amem-access.log` (read-only)
- **G5 — the live store is READ-ONLY.** Replay and dumps run on a `mktemp -d` copy of
  `/projects/_tmp/c48-corpus` under `/projects/_tmp/`. Never open `~/.local/share/amem*` or the host store.
- **G6 — report raw output, never summed totals.**
- **G7 — do NOT touch the query path's base retrieval** (N1), `17-order-parity.py`, `entity_reader.rs`, or
  the `graph-context` route.
- **G8 — do NOT deploy the hook** or edit `~/.hermes/hooks/agent-memory-pre.sh`. The repo copy is changed;
  deployment is the orchestrator's step.
- **G9 — do NOT tune to the target.** `relation_min_terms`, the df share, `max_relations`, the 70%/≤1-in-10
  targets, the off-topic list and the R10 rule are frozen. **A measured negative is a result; an unmeasured
  lane is not.**
- **G10 — report a wrong premise rather than coding around it.** Examples:
  - `--log` not reproducing 8/37/35;
  - spec-26 artefacts missing;
  - a real relation with zero items appearing (contradicting the measured 0).
- **G11 — quota.** On a Claude CLI spend limit: stop, report the exact reset time, and do not blind-retry
  (the run resumes). Billing/payment errors go to the user immediately.
- **G12 — no release build; no destructive commands** (no `rm -rf`; scratch copies are left for the
  orchestrator).

### Error handling expectations

- A zero-evidence relation, or one with no live evidence, is **skipped and counted**, never returned as a
  match with no items. It is also never collapsed into "no match" without a counter, because "the graph
  knows a relation but cannot prove it" is different from "no relation matched".
- `relations=true` on a store without the entity graph behaves as the lane does today: route error when
  the feature is disabled, and fail-open empty in MCP.
- `27r-relation-share.py` exits non-zero on a missing log, a window with fewer than 80 firings, or a
  replay row count ≠ 80. It never computes a share over a partial set.
- The hook stays fail-open: a malformed `relations` field yields `N_RELS = 0` and no relation lines, never
  an error in the injected text.

---

## Files to Modify

| File | Change |
|------|--------|
| `crates/core/src/graph_retrieval.rs` | `match_relations`, `MatchedRelation`, `RelationMatchStats`, `DEFAULT_RELATION_TARGETS`, the new `LaneConfig` fields, `via_relations`/`relation_count` labels, additive rank; `relmatch_` tests (R1–R4, N2) |
| `crates/core/src/memory.rs` | `graph_lane_retrieve_with` returns matched `relations`; counts `no_live_evidence` (R3) |
| `crates/server/src/routes/graph_lane.rs` | `relations` param; top-level `relations`; item labels; `stats.relations` (R5) |
| `crates/server/tests/integration_graph_lane_surface.rs` | `relmatch_` tests (R3, R5, N1) |
| `crates/mcp/src/tools.rs` | `relations` input; `relations` output; labels (R5) |
| `crates/mcp/tests/graph_lane_hops.rs` | `relmatch_graph_lane_tool_relations_opt_in` (R5) |
| `crates/core/src/grade_gate.rs` | the relation-block material builder for `lane-rel` (R7) |
| `crates/core/examples/entity_grade.rs` | `--graph-arm lane-rel`; `--relation-share <out.tsv>` no-LLM mode (R7, R8) |
| `deploy/hermes/agent-memory-pre.sh` | **NO CHANGE EXPECTED** (C139 already fixed the counters). Touched only if the R6 harness exposes a real gap — repo copy only |
| `specs/checks/27r-arm-dump.sh` | new (R7) |
| `specs/checks/27r-hook-counters.sh` | new (R6) |
| `specs/checks/27r-relation-share.py` | new: `--log`, `--replay`, `--after-deploy` (R8) |
| `specs/checks/27r-default-relations.py` | new (R10) |
| `crates/core/src/README.md` | one paragraph: relation matching, its thresholds and counters, and why `strength` is excluded |

**Not modified:**
- `crates/core/src/search.rs` and `crates/server/src/routes/search.rs`
- `crates/core/src/entity_reader.rs` and `crates/core/src/entity_graph.rs`
- `crates/server/src/routes/graph_context.rs`
- `specs/checks/17-order-parity.py`
- the spec-26 scripts `g5-arm-run.sh`, `g5-arm-verdict.py` and `26h-*` (used, not edited)
- every `Cargo.toml`
- `~/.hermes/**`
- `crates/demo-repo/`