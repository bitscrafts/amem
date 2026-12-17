# amem — spec-26: graph multi-hop traversal
#: depends=- status=review block=-

- **Project**: `/projects/amem`
- **Priority**: the lane walks one hop (entity → its items), so it cannot surface "what connects X to Y". This spec adds bounded multi-hop traversal and measures whether it earns a default.
- **Status**: IMPLEMENTED — awaiting review 20261004T022244Z · *(lifecycle: SPECIFIED → IN PROGRESS
  on dispatch → IMPLEMENTED — awaiting review → DONE after the orchestrator
  commits and updates HANDOFF.md)*
- **Source**: docs/04-development/2026-09-29-graph-production-readiness-and-graphrag-comparison.md §1 (row 2), §4 (item 3) (2026-09-29)
- **Executor**: claude+sonnet (implement §Requirements exactly; do NOT commit; do NOT edit this spec)
- **Measured baseline**: G5 order-averaged +0.375 (40 questions) vs bar +0.50
- **Depends-On**: none. **Specs 25 and 27 depend on this one**, because this spec creates the shared
  G5 arm harness (`--graph-arm`, `specs/checks/g5-arm-run.sh`, `specs/checks/g5-arm-verdict.py`).
- **Split recommendation**: two passes. Part A = R1–R9 plus their tests (code only, no model calls).
  Part B = R10–R12 (dump the arms, judge them, fix the default). Part B spends about 105 minutes of judge
  calls and must not begin until Part A is green.

> **Current order-averaged G5: `+0.375` on 40 questions (11W/3L/22T on the 36-question CLEAN population;
> base 8.153 → graph 8.528). The frozen bar to change the query path is `+0.50`.**

---

## Verified Premises

Each premise is labelled CONFIRMED (read or run by the author on 2026-09-29, with `file:line`) or INFERRED.

- **CONFIRMED** `crates/core/src/graph_retrieval.rs:60-98`: `graph_lane_items(query, entities, relations,
  ReaderConfig)` calls `entity_reader::context_for_query`. It unions `c.entity.items` over the selected
  entities, then sorts by `(entity_count desc, key asc)`. It goes **one hop only** (entity → its items) and
  never reads `relations` except to pass them through.
- **CONFIRMED** `graph_retrieval.rs:117-132`: `rank_retrieved` sorts by `(entity_count desc, importance desc,
  timestamp desc, key asc)`.
- **CONFIRMED** `graph_retrieval.rs:256-270`: the existing test
  `rank_retrieved_orders_by_entity_count_then_importance_then_recency` builds `GraphLaneRetrieved` with
  struct literals. Adding fields to that struct therefore requires mechanical edits to these literals.
- **CONFIRMED** `crates/core/src/memory.rs:993-1024`: `AgentMemory::graph_lane_retrieve(query, k)` runs
  `store.dump_entity_graph()`, then `graph_lane_items(.., ReaderConfig::default())`, then `get_item` per
  candidate (missing keys are skipped), then `rank_retrieved`, then `truncate(k)`.
- **CONFIRMED** `memory.rs:208-216`: the trait `MemoryService::graph_lane_retrieve` has a default body that
  returns `Unsupported`.
- **CONFIRMED** `memory.rs:2174-2180`: the `impl MemoryService for AgentMemory` delegates to that method.
- **CONFIRMED** `crates/server/src/routes/graph_lane.rs:74-118`: the route over-fetches `k + exclude.len()`,
  filters `exclude_keys`, then takes `k`. The response is `{query, lane, items:[{..item, matched_entities,
  entity_count}]}`.
- **CONFIRMED** `crates/mcp/src/tools.rs:842-908`: the `graph_lane` MCP tool uses the same over-fetch,
  filter and take logic, with default k = 5. It is fail-open: on error it returns `{"lane":"empty","items":[]}`.
- **CONFIRMED** `crates/server/tests/integration_graph_lane_surface.rs:224`:
  `calling_graph_lane_never_changes_base_search_results` asserts that `/search` bytes are identical before
  and after a `/graph-lane` call. `specs/checks/24-base-unchanged.sh` runs it with
  `-p agent-memory-server --features entity-graph,llm`.
- **CONFIRMED — the load-bearing premise.** `crates/core/src/grade_gate.rs:64-98`:
  `build_question_materials` builds the **G5 graph arm from `entity_reader::context_for_query`**, as
  `base_material + "\n\nGRAPH CONTEXT:\n" + rendered.render()`. It does **not** use `graph_retrieval`.
  **G5 has therefore never measured the spec-24 lane.** Re-running `17-order-parity.py` on the existing
  inputs cannot measure anything this spec changes: a new arm's inputs must be dumped.
- **CONFIRMED (run)**: `./target/release/examples/entity_grade <mktemp copy of /projects/_tmp/c48-corpus>
  /projects/_tmp/eval-questions.jsonl 40 --dump-inputs <out>` wrote 40 lines in 6.2 s. The output is
  **byte-identical** (`cmp`) to `/projects/_tmp/eg/g5-inputs.jsonl`. The on-record baseline is therefore
  reproducible from the store copy. That run also printed: corpus items 1187; graph 8627 entities, 14335
  relations; top_k = 5; CLEAN 36/40.
- **CONFIRMED** `specs/checks/17-order-parity.py:51-53`: `INPUTS`, `READINGS` and `GRADE_LOG_DIR` are
  environment-overridable.
- **CONFIRMED** `17-order-parity.py:259`: the verdict path is **hard-coded** to
  `/projects/_tmp/g5-rerun/verdict.json`. Any re-run therefore **overwrites the on-record baseline
  verdict**. The baseline's sha256 on 2026-09-29 is
  `6f2d00f98294692f6225bcb42adf85b85ec6ea9be95ce3e3a3b7eca6dec45f7e`.
- **CONFIRMED** `17-order-parity.py:232-238`: the script's own verdict covers **all complete pairs (40)**
  and has no CLEAN split. `verdict.json` records gain +0.350, 13/4/23.
- **CONFIRMED (run)**: recomputing from `/projects/_tmp/g5-rerun/order-readings.jsonl` with CLEAN =
  `covered && gold_rank != null` (read from `g5-inputs.jsonl`) gives exactly **CLEAN n=36, base 8.153,
  graph 8.528, +0.375, 11/3/22** and **ALL n=40, +0.350, 13/4/23**.
- **CONFIRMED (run, graph shape rebuilt from `/projects/_tmp/entity-cache.jsonl` with the same
  normalisation; counts match the store: 8627 / 14335)**:
  - items per entity: median 1, p90 3, p99 12, max 162 (`pidag`)
  - neighbour degree: median 2, p90 6, p99 23, max 401; 226 isolated entities
  - components: the largest holds 7880 of 8627 entities
  - distinct items reachable from 200 sampled entities (median / p90):

    | hops | median items | p90 items |
    |---|---|---|
    | 1 | 6 | 162 |
    | 2 | 97.5 | 787 |
    | 3 | 585 | 1077 |

  The corpus holds 1187 items, so two hops reach two-thirds of it at p90. **The explosion is measured,
  not hypothetical.**
- **CONFIRMED (run)**: relation `strength` over 14370 extracted relations: 0.8 = 38.1%, 0.9 = 37.5%,
  1.0 = 5.9%, and ≤ 0.7 = 18.5%. Strength is saturated and carries almost no ranking signal.
- **CONFIRMED (run)**: the brief's suggested guard `! git diff --name-only -- crates/core/src/search.rs
  crates/server/src/routes/search.rs` **exits 1 on a clean tree**, because `git diff --name-only` always
  exits 0. This spec uses `git diff --quiet -- …`, which exits 0 exactly when the paths are unchanged.
- **INFERRED**: judge cost per arm is about 35 minutes for 40 questions. The figure comes from the
  2026-09-29 run in `docs/04-development/2026-09-29-g5-order-averaged-verdict.md`. Every arm regenerates
  both answers, so an arm costs roughly one full run.

---

## Overview

The spec-24 lane turns a query into seed entities (via `context_for_query`) and returns the union of their
`.items`. That is one hop. A question whose answer lives in an item that mentions **neither** queried
entity — only something both are connected to — is invisible to it. "What connects X to Y" is the
canonical case.

Multi-hop is the second-ranked structural gap in the production-readiness assessment (§1 row 2).

**The honest expectation is modest.** GraphRAG-Bench (arXiv:2506.05690) measured graph retrieval
improving reasoning depth by **only 4.5%** on multi-hop questions, at **2.3× latency**, and found GraphRAG
"frequently underperforms vanilla RAG on many real-world tasks". Selective Forgetting (arXiv:2608.28978)
measured a **two-hop** entity-relation subgraph *losing* to a flat vector baseline: 0.417 vs 0.468 on
LongMemEval.

The G5 questions are **fact lookup** (each is generated from one gold item), which is the regime where the
literature expects no graph win. The implementer should therefore expect a near-threshold or null result,
and must not tune toward the bar.

**Why the design is shaped this way:**

- **Bounded.** Two hops reach a median 97.5 and a p90 787 of 1187 items (see Verified Premises).
- **Union-only.** The lane already cannot harm base results, and multi-hop must keep that property.
- **Measured before it gets a default.** No hop count is chosen because it "looks reasonable".

The frozen rule: **if the measurement fails the bar, the honest outcome is to NOT ship the lane and report
the number — a measured negative is a result; an unmeasured lane is not.** For this spec, "not shipping"
means `DEFAULT_HOPS` stays `1`, so the served default is byte-for-byte today's behaviour. Multi-hop remains
available only as an explicit opt-in (`hops=2|3`), labelled as such.

---

## Requirements

### Functional

- **R1 (hop-bounded traversal, pure)**: add to `graph_retrieval.rs`:
  - `pub struct LaneConfig { pub hops: u8, pub per_entity_fanout: usize, pub frontier_cap: usize,
    pub max_extra_candidates: usize, pub hub_item_limit: usize }`
  - `LaneConfig::default()`, equal to `{ hops: DEFAULT_HOPS, per_entity_fanout: 8, frontier_cap: 48,
    max_extra_candidates: 200, hub_item_limit: 25 }`
  - `pub const DEFAULT_HOPS: u8 = 1;`, which is changed only by R12
  - `pub fn graph_lane_items_with(query, entities, relations, reader_cfg: ReaderConfig, lane: LaneConfig)
    -> Result<(Vec<GraphLaneItem>, LaneStats), LaneConfigError>`

  **Seeds.** Seeds are exactly the entities `context_for_query` selects, which is today's rule. Their items
  are **hop 1**.

  **Traversal.** Hop h+1 expands from the hop-h frontier entities over `relations`, treated as undirected
  (an edge counts whether the frontier entity is its source or its target), to entities not yet visited.
  The items of entities first reached at hop h+1 are hop h+1 candidates.

  **Valid range.** `hops` must be in `1..=3`. Any other value returns `Err(LaneConfigError::HopsOutOfRange)`.
  The value is never clamped silently.

- **R2 (hops=1 is today, exactly)**: with `hops = 1`, `graph_lane_items_with` returns the same keys, in the
  same order, with the same `matched_entities` and `entity_count`, as today's `graph_lane_items`.
  `graph_lane_items` keeps its signature and becomes
  `graph_lane_items_with(.., LaneConfig { hops: 1, ..Default::default() })` with the items unwrapped. It
  must not reference `DEFAULT_HOPS`: its contract is "one hop", whatever the served default becomes.

- **R3 (labels say which hop and why)**: `GraphLaneItem` gains three fields:
  - `pub hop: u8`: the **minimum** hop at which the item was reached.
  - `pub seed_count: usize`: the number of distinct seed entities from which the item is reachable within
    `hops`.
  - `pub path: Vec<String>`: entity display names from one seed to the entity whose `.items` held the key.
    It has length 1 at hop 1, length 2 at hop 2, and so on. When several shortest paths exist, the
    lexicographically smallest sequence of normalised names is chosen.

  `matched_entities` remains the names of the entities **at the item's minimum hop** whose `.items` contain
  the key.

  `GraphLaneRetrieved` gains the same three fields. In existing struct literals in tests, the implementer
  may **add** `hop: 1, seed_count: <entity_count>, path: vec![<name>]`. No existing assertion may change.

- **R4 (ranking)**: `graph_lane_items_with` sorts candidates by
  `(seed_count desc, hop asc, entity_count desc, key asc)`. `rank_retrieved` sorts by
  `(seed_count desc, hop asc, entity_count desc, importance desc, timestamp desc, key asc)`.

  At `hops = 1`, `seed_count == entity_count` and every `hop == 1`, so both orders reduce to today's (R2).

  An item reached from two seeds through a shared neighbour (the "connects X to Y" item) therefore ranks
  alongside hop-1 items that are also referenced by two seeds.

- **R5 (explosion control, with counters, never silent)**: `LaneStats` reports every drop:

  ```rust
  pub struct LaneStats {
      pub seeds: usize,
      pub hops: u8,
      pub entities_per_hop: Vec<usize>,
      pub fanout_capped: usize,
      pub frontier_capped: usize,
      pub hub_items_skipped: usize,
      pub candidates_capped: usize,
      pub candidates_total: usize,
  }
  ```

  The caps, in the order they apply:
  - **Per-entity fan-out.** Each frontier entity follows at most `per_entity_fanout` neighbours. Neighbours
    are chosen by `(sum of evidence items over the connecting relations desc, neighbour item_degree asc,
    neighbour normalised key asc)`. Each edge not followed adds 1 to `fanout_capped`.
  - **Frontier size.** Each hop's new frontier keeps at most `frontier_cap` entities, in the same order.
    Each entity dropped adds 1 to `frontier_capped`.
  - **Hub items.** An entity reached at hop ≥ 2 whose `item_degree > hub_item_limit` still acts as a bridge
    for the next hop, but contributes **no items**. Each item not added adds 1 to `hub_items_skipped`.
  - **Extra candidates.** Candidates at hop ≥ 2 are capped at `max_extra_candidates` in total, in ranking
    order. Each item dropped adds 1 to `candidates_capped`.

  **Hop-1 candidates are never capped**, which preserves R2.

- **R6 (relation `strength` is not used)**: neither selection nor ranking reads `RelationRecord::strength`.
  It is an LLM-emitted value where the same pair is seen again keeps the maximum (`entity_graph.rs:86-88`),
  and 75.6% of values sit at 0.8–0.9. It is not a confidence.

- **R7 (store-backed retrieval with stats)**: add `AgentMemory::graph_lane_retrieve_with(query, k,
  lane: LaneConfig) -> Result<GraphLaneOutcome>`, where
  `GraphLaneOutcome { items: Vec<GraphLaneRetrieved>, stats: LaneStats }`. It follows today's
  dump → items → `get_item` (missing keys skipped) → `rank_retrieved` → `truncate(k)` flow.

  Add the matching `MemoryService` trait method, with a default that returns `Unsupported`, plus the
  delegating impl. The existing `graph_lane_retrieve(query, k)` keeps its signature and delegates with
  `LaneConfig { hops: 1, ..Default::default() }`.

- **R8 (route)**: `GET /v1/memory/{topic}/graph-lane` accepts an optional `hops`, defaulting to
  `DEFAULT_HOPS`.
  - Out-of-range `hops` returns **400**, with a body that names the valid range.
  - Each item gains `hop`, `seed_count` and `path`.
  - The response gains a top-level `stats` object carrying every `LaneStats` field.
  - `exclude_keys` and the over-fetch behave as today.

- **R9 (MCP tool)**: the `graph_lane` MCP tool accepts an optional `hops` with the same default and range.
  - Out of range returns `{"error": "hops must be 1..=3"}`. This is an input error, not a fail-open empty
    lane, because the caller must learn that the request was wrong.
  - Items carry `hop`, `seed_count` and `path`, and the output carries `stats`.
  - The tool description gains one sentence: `hops` > 1 is opt-in and unmeasured-by-default.

- **R10 (the G5 arm harness — shared by specs 25 and 27)**:
  - **Flag.** `crates/core/examples/entity_grade.rs` accepts `--graph-arm <arm>`, with `reader` as the
    default. `reader` must produce **byte-identical** output to today.
  - **Lane arms.** This spec adds the arms `lane-h1`, `lane-h2` and `lane-h3`.
  - **Material builder.** A new pure function in `grade_gate.rs`, `build_lane_material(base_material,
    base_keys, ranked: &[GraphLaneRetrieved], k_lane: usize) -> String`, returns:

    ```
    base_material + "\n\nGRAPH LANE ITEMS:\n"
      + for each of the first k_lane items whose key is NOT in base_keys:
          "\n[item {key}] (hop {hop}; via {matched_entities joined ", "}; path {path joined " -> "})\n{content truncated to 1200 chars as trunc() does}\n"
    ```

    When no item survives the exclusion, it returns `base_material + "\n\nGRAPH LANE ITEMS:\n(none)\n"`.
  - **Constant.** `k_lane` is `4`, the value the production hook passes to `/graph-lane`
    (`deploy/hermes/agent-memory-pre.sh`, `k=4`).
  - **Ranking in the dump.** Lane ranking in the dump uses `rank_retrieved` over the `MemoryItem`s
    `entity_grade` already holds.

  Three new checked-in scripts complete the harness:
  - `specs/checks/g5-arm-verdict.py`: computes ALL and CLEAN from any inputs and readings pair, and can
    reproduce the baseline.
  - `specs/checks/g5-arm-run.sh`: runs `17-order-parity.py` for one arm under
    `/projects/_tmp/g5-arms/<arm>/`, protecting the baseline `verdict.json`.
  - `specs/checks/26h-arms-dump.sh`: dumps all four arms from one fresh store copy and asserts the harness
    invariants.

  Their exact behaviour is under **Architecture → harness**.

- **R11 (measure hops ∈ {1, 2, 3})**:
  - Judge `lane-h1`, `lane-h2` and `lane-h3` with `g5-arm-run.sh`.
  - An arm whose `graph_material` is byte-identical to `lane-h1`'s for all 40 questions is **not judged**.
    Its directory gets a file named `IDENTICAL_TO` containing `lane-h1`, and its gains are defined as
    `lane-h1`'s. This saves roughly 35 minutes of calls and is reported as such.
  - `specs/checks/26h-default-hops.py` prints the gain/cost table (see Exit Criteria).

- **R12 (the default is decided by a frozen rule)**. Let `C_h` and `A_h` be arm `lane-h{h}`'s CLEAN and
  ALL order-averaged gains.
  1. A hop count `h ∈ {2, 3}` is **eligible** iff all three hold:
     - `C_h ≥ 0.50`
     - `A_h ≥ 0.50`
     - `C_h ≥ C_1 + 0.10`
  2. If no hop count is eligible, `DEFAULT_HOPS = 1`.
  3. If exactly one is eligible, it becomes the default.
  4. If both are eligible, `DEFAULT_HOPS = 3` only if `C_3 ≥ C_2 + 0.10`; otherwise it is `2`.

  The +0.10 margin exists because each extra hop costs latency (2.3× class, per GraphRAG-Bench) and 40
  questions cannot resolve smaller differences. The rule is frozen here and must not be adjusted after
  reading the numbers.

### Non-Functional

- **N1 (base retrieval untouched)**: `crates/core/src/search.rs` and `crates/server/src/routes/search.rs`
  are unchanged. `/search` stays byte-identical whether `/graph-lane` is called with `hops=3` or with a
  query that matches nothing.
- **N2 (no new dependency)**: no crate is added to any `Cargo.toml`. BFS uses `std` collections. Iteration
  that affects output order uses sorted containers (`BTreeMap`/`BTreeSet`) or explicit sorts, never
  `HashMap` iteration order.
- **N3 (gates)**:
  - `cargo test --workspace` stays green, and the test count only goes up.
  - `cargo clippy --workspace --all-targets -- -D warnings` stays at 0.
  - `cargo fmt --all -- --check` stays at 0.
- **N4 (baseline protected)**: after all runs, the on-record `/projects/_tmp/g5-rerun/verdict.json` and
  `order-readings.jsonl` are byte-identical to their state on 2026-09-29.

---

## Architecture

```mermaid
flowchart TD
    Q["query"] --> R["entity_reader::context_for_query (UNCHANGED) → seed entities"]
    R --> H1["hop 1: seed.items (never capped)"]
    R --> F["frontier = seeds"]
    F --> X["for h in 2..=hops: follow relations (undirected)<br/>per_entity_fanout → frontier_cap → hub_item_limit"]
    X --> HN["hop-h items (≤ max_extra_candidates total)"]
    H1 --> U["union by key: min hop, seed set, matched_entities, path"]
    HN --> U
    U --> S["sort (seed_count↓, hop↑, entity_count↓, key↑) + LaneStats"]
    S --> M["AgentMemory::graph_lane_retrieve_with → get_item → rank_retrieved → k"]
    M --> RT["/graph-lane?hops= (route) · graph_lane{hops} (MCP)"]
    S --> G["entity_grade --graph-arm lane-hN → build_lane_material → inputs.jsonl"]
    G --> J["g5-arm-run.sh → 17-order-parity.py (UNCHANGED) → g5-arm-verdict.py"]
    J --> D["26h-default-hops.py: frozen rule → DEFAULT_HOPS"]
```

**Key decision: traverse from the seeds `context_for_query` already selects, and add nothing to matching.**
The lexical lane failed its harm gate because it changed the *query* (29 gained, 286 lost; see
`entity_reader.rs:15-27`). Multi-hop changes only which items are *added* after matching. It introduces no
new matching surface.

- *Rejected:* seeding from base-search hits via `expand_entity_graph`
  (`redb_store.rs:1273`). That couples the lane to base retrieval, which N1 forbids.

**Key decision: union-append, never re-rank base.** The lane's output is a separate list. The route, the
MCP tool and the G5 material all append lane items after base results, excluding base keys. `lost = 0`
remains a structural property, not a measured one.

- *Rejected:* fusing lane items into the base top-k with RRF. That reopens the exact failure the lexical
  lane measured.

**Key decision: rank by `seed_count` first.** A hop-2 item reached from two seeds is precisely the
"connects X to Y" evidence.

- *Rejected:* ranking hop ascending first. Hop-1 items then always fill the `k_lane = 4` slots and hop ≥ 2
  never reaches the material. The measurement would be vacuous by construction.
- *Accepted cost:* at `hops ≥ 2`, a hop-1 item's `seed_count` can rise when another seed reaches it through
  a neighbour. This reorders hop-1 items relative to `hops = 1`. It is intended, and it is why only `hops = 1`
  is required to be identical to today.

**Key decision: neighbour selection prefers evidence count, then specificity.** The rule is
`(evidence items desc, item_degree asc, key asc)`.

- *Rejected:* `strength`, which is saturated (R6).
- *Rejected:* raw degree. It walks straight into the 401-neighbour hub.

**Key decision: cap defaults are derived from the measured shape, not taste.**

| cap | default | measured basis |
|---|---|---|
| `per_entity_fanout` | 8 | neighbour-degree p90 is 6, so ≥90% of entities are uncapped and hubs are bounded |
| `hub_item_limit` | 25 | items-per-entity p99 is 12, so only true hubs are affected |
| `max_extra_candidates` | 200 | above the 2-hop median reach (97.5 items), well under the p90 (787) |
| `frontier_cap` | 48 | 4 × the 12 seeds `ReaderConfig` allows |

The caps are bounds, not the measured quantity. The hop count is the measured quantity (R11/R12), and
`stats` shows how often each cap fired.

**Harness (R10), exactly:**

- **`specs/checks/26h-arms-dump.sh`**
  1. Builds `entity_grade` in debug:
     `cargo build -p agent-memory-core --example entity_grade --features entity-graph,llm`. A release build
     is **not** needed.
  2. Creates `W=$(mktemp -d /projects/_tmp/g5-arms-store.XXXXXX)`, refusing to continue if `W` is empty or
     not a directory, and copies `/projects/_tmp/c48-corpus` into `$W/store` with `cp -a`.
  3. Runs `--dump-inputs` once per arm (`reader`, `lane-h1`, `lane-h2`, `lane-h3`), writing
     `/projects/_tmp/g5-arms/<arm>/inputs.jsonl`.
  4. Asserts, each failing the script loudly:
     - (a) `cmp` of the `reader` dump against `/projects/_tmp/eg/g5-inputs.jsonl` succeeds.
     - (b) every arm's `base_material` equals the `reader` dump's, question by question.
     - (c) every arm's `graph_material` **starts with** its `base_material`. This is the append-only
       property at material level.
     - (d) `lane-h1` differs from `reader` on at least one question. This proves the arm switch is live.
  5. Writes `IDENTICAL_TO` markers per R11.
  6. Prints, per arm:
     - mean `graph_material` chars
     - mean lane candidates
     - mean of each `LaneStats` counter
     - mean and p95 in-process lane latency in ms (the time for `graph_lane_items_with`, excluding the
       one-time graph dump)
     - the number of questions whose material differs from `lane-h1`

     `entity_grade` must emit these as `key<TAB>value` lines in `--dump-inputs` mode.
  7. Leaves `$W` in place; it is a scratch copy and the orchestrator removes it.
- **`specs/checks/g5-arm-run.sh <arm> [--inputs <path>]`**
  1. Sets `INPUTS` (default `/projects/_tmp/g5-arms/<arm>/inputs.jsonl`), plus
     `READINGS=/projects/_tmp/g5-arms/<arm>/order-readings.jsonl` and
     `GRADE_LOG_DIR=/projects/_tmp/g5-arms/<arm>/grade-logs`.
  2. Before the run: if `/projects/_tmp/g5-arms/baseline-verdict.json` is absent, copies
     `/projects/_tmp/g5-rerun/verdict.json` there, then verifies the copy's sha256 equals the value in
     Verified Premises. It aborts otherwise.
  3. Runs `python3 specs/checks/17-order-parity.py`. Its rc 1 means "FAIL the bar", **not** a script error,
     so the wrapper records it and continues.
  4. Moves `/projects/_tmp/g5-rerun/verdict.json` to `/projects/_tmp/g5-arms/<arm>/verdict-17.json`.
  5. Copies `baseline-verdict.json` back and re-verifies the sha256.
  6. Runs `python3 specs/checks/g5-arm-verdict.py --arm <arm>`.
  7. Is resumable: a re-run only requests missing pairs, because `17-order-parity.py` resumes on `READINGS`.
- **`specs/checks/g5-arm-verdict.py`**
  - **`--arm <arm> [--thematic]`**
    1. Reads the arm's `inputs.jsonl` and `order-readings.jsonl`.
    2. Exits 1 with `INCOMPLETE <n>/<N>` unless every question has both orders. With an `IDENTICAL_TO`
       marker, it copies the target arm's verdict instead.
    3. Computes per-question order-averaged scores exactly as `17-order-parity.py:238`.
    4. Writes `/projects/_tmp/g5-arms/<arm>/verdict.json`:
       `{"arm", "all": {n, base, graph, gain, win, loss, tie}, "clean": {…same…}, "bar": 0.5}`.
       CLEAN = `covered && gold_rank is not None` from the inputs. `--thematic` computes `all` only;
       `clean` is `null` (spec-25 uses it).
    5. Prints the JSON raw.
    6. Exits **0 whenever the measurement is complete, PASS or FAIL**. Failing the bar is a result, not an
       error.
  - **`--reproduce-baseline`** reads `/projects/_tmp/eg/g5-inputs.jsonl` and
    `/projects/_tmp/g5-rerun/order-readings.jsonl`. It exits 0 iff it computes:
    - CLEAN `n=36`, base `8.153`, graph `8.528`, gain `+0.375`, `11/3/22`
    - ALL `n=40`, gain `+0.350`, `13/4/23`

    Values compare at 3 decimals. This is the proof that the CLEAN rule is the on-record one.

**What this spec is not:**
- Not relation matching (spec-27).
- Not communities (spec-25).
- Not a hook change: the hook keeps calling `/graph-lane` without `hops`, so it gets `DEFAULT_HOPS`.
- Not a change to `17-order-parity.py`, which is the frozen instrument.
- Not a change to `entity_reader.rs`.

---

## TDD Contract

Core unit tests live in the `graph_retrieval.rs` test module unless noted; server tests are in
`crates/server/tests/integration_graph_lane_surface.rs`. All new test names start with `multihop_` (or
`lane_material_`) so the filters below cannot match pre-existing tests.

| id | test | given | expects |
|----|------|-------|---------|
| R1 | `multihop_hop2_reaches_a_bridge_item_hop1_cannot` | X (item/x), Y (item/y), N (item/n only); relations X–N, N–Y; query "x y" | hops=1: no item/n. hops=2: item/n, `hop==2`, `seed_count==2`, path `[X,N]` or `[Y,N]` (lexicographically smallest) |
| R1-CONTROL | `multihop_hop2_does_not_reach_an_unconnected_item` | same graph plus Z (item/z) with no relation to X/N/Y | item/z absent at hops 1, 2 and 3. **Catches "hops adds every item in the component/graph".** |
| R1-RANGE | `multihop_hops_out_of_range_is_rejected` | hops = 0 and hops = 4 | `Err(HopsOutOfRange)` for both, never a clamp |
| R2 | `multihop_hops1_is_identical_to_the_one_hop_lane` | the existing `graph()` fixture plus a relation-rich fixture (≥6 entities, ≥5 relations, one of which makes hop 2 add an item); ≥4 queries | `graph_lane_items_with(hops=1)` keys, order, `matched_entities` and `entity_count` equal those of a **test-local `one_hop_reference()`**: a verbatim copy of today's `graph_lane_items` body (`graph_retrieval.rs:66-97`) pasted into the test module. Comparing against `graph_lane_items` itself would be tautological once it delegates to `_with` |
| R2-EMPTY | `multihop_empty_seed_set_returns_nothing_at_every_hop` | query "zzzznotinthegraph" | empty items and all-zero `LaneStats` counters at hops 1, 2 and 3. **The near-miss control: an empty subgraph must add nothing.** |
| R3 | `multihop_label_is_minimum_hop` | item/a held by seed X and by X's neighbour N | at hops=2, item/a has `hop==1` and `matched_entities==["X"]` |
| R4 | `multihop_bridge_outranks_single_seed_hop2_item` | two hop-2 items: one reached from 2 seeds, one from 1 | the 2-seed item ranks first |
| R5a | `multihop_fanout_cap_drops_and_counts` | seed S with 20 neighbours, fanout 8 | exactly 8 followed; `fanout_capped == 12`; the chosen 8 follow the stated order |
| R5b | `multihop_candidate_cap_drops_and_counts` | hop-2 items exceed `max_extra_candidates = 5` | exactly 5 hop-2 items; `candidates_capped == excess`; **all hop-1 items present** |
| R5c | `multihop_hub_contributes_no_items_but_bridges` | hop-2 entity with `item_degree > hub_item_limit`, which neighbours a hop-3 entity | hub items absent and counted in `hub_items_skipped`; the hop-3 entity's items present at hops=3 |
| R6 | `multihop_strength_does_not_affect_selection` | two neighbours differing only in `strength`, fanout 1 | output identical after swapping their strengths |
| N2 | `multihop_deterministic_under_input_permutation` | the same records, `entities` and `relations` vectors reversed or shuffled with a fixed shuffle | identical output and identical `LaneStats` |
| R8 | `multihop_default_request_is_unchanged` | server fixture; `/graph-lane?q=pi&k=10` with no hops, and with `hops=1` | same keys in the same order; each item has `hop==1`; `stats` present |
| R8-RANGE | `multihop_hops_out_of_range_is_400` | `/graph-lane?q=pi&hops=4` | 400; the body names `1..=3` |
| N1 | `multihop_calling_graph_lane_with_hops3_never_changes_base_search_results` | as the spec-24 test, but calling `/graph-lane?q=pi&hops=3` between the searches | `/search` bytes identical and non-empty |
| N1-CONTROL | `multihop_empty_subgraph_query_never_changes_base_search_results` | `/graph-lane?q=zzzznotinthegraph&hops=3` between the searches | lane `"empty"`, all `stats` counters 0, `/search` bytes identical |
| R9 | `multihop_graph_lane_tool_accepts_hops_and_labels_hop` (new file `crates/mcp/tests/graph_lane_hops.rs`, `--features entity-graph`) | tool called via `AgentMemoryTools` over a seeded `AgentMemory`; hops=2 and hops=9 | hops=2: items carry `hop`, output has `stats`. hops=9: `{"error": …}` |
| R10 | `lane_material_starts_with_base_and_excludes_base_keys` (in `grade_gate.rs` tests) | base keys {a,b}; ranked lane [a, c, d] | output starts with `base_material`; contains `[item c]` and `[item d]`; not `[item a]`; empty lane gives `(none)` |

**R2 is the acceptance test.** A plausible implementation satisfies it in appearance only by adding hop
logic that *also* reorders hop-1 results, for example by sorting hop ascending first, or by computing
`seed_count` differently from `entity_count` at hops=1. The unit tests on the tiny fixture would still pass.

The implementer must:
The most likely real defect is an off-by-one in the hop count. The brief itself calls today's lane
"one hop", and a traversal that follows one relation edge when `hops == 1` is an easy misreading.

1. **Write the wrong version first.** Make the traversal loop run `for h in 1..=hops` instead of
   `for h in 2..=hops`, so that `hops = 1` follows one relation edge.
2. **Run `multihop_hops1_is_identical_to_the_one_hop_lane` and watch it fail.** If it does not fail, the
   fixture is too weak: strengthen it until it does.
3. **Revert, run it again, and paste both outputs.** A test that cannot fail on this change proves nothing.

**R1-CONTROL is the second one to watch.** The naive BFS with no fan-out logic still passes R1. Only the
control, an unconnected entity, catches an implementation that unions "everything in the graph".

---

## Exit Criteria

**Part A — code (no model calls):**

- [ ] `cargo test -p agent-memory-core --features entity-graph --lib multihop_ 2>&1 | grep -qE "^test result: ok\. [1-9]"` — R1–R6 and N2 unit tests exist and pass (R1–R6, N2)
- [ ] `cargo test -p agent-memory-core --features entity-graph,llm --lib lane_material_ 2>&1 | grep -qE "^test result: ok\. [1-9]"` — material builder (R10)
- [ ] `cargo test -p agent-memory-server --features entity-graph,llm --test integration_graph_lane_surface multihop_ 2>&1 | grep -qE "^test result: ok\. [1-9]"` — route: default unchanged, range, and base-search byte identity with its control (R8, N1)
- [ ] `cargo test -p agent-memory-mcp --features entity-graph --test graph_lane_hops multihop_ 2>&1 | grep -qE "^test result: ok\. [1-9]"` — MCP tool (R9)
- [ ] `bash specs/checks/24-base-unchanged.sh` — the spec-24 byte-identity test still passes [guard] (N1)
- [ ] `git diff --quiet -- crates/core/src/search.rs crates/server/src/routes/search.rs` — base retrieval untouched [guard] (N1)
- [ ] `git diff --quiet -- specs/checks/17-order-parity.py crates/core/src/entity_reader.rs crates/core/src/entity_graph.rs` — the instrument and the reader are untouched [guard]
- [ ] `grep -q "pub const DEFAULT_HOPS: u8" crates/core/src/graph_retrieval.rs` — the default is a named constant (R1)
- [ ] `! grep -nE "\.strength" crates/core/src/graph_retrieval.rs` — strength is not read by the lane [guard] (R6)
- [ ] `! git diff -- crates/core/Cargo.toml crates/server/Cargo.toml crates/mcp/Cargo.toml Cargo.toml | grep -qE "^\+[a-z_-]+ *="` — no dependency added [guard] (N2)
- [ ] `cargo test --workspace` — the default-feature suite is green [guard] (N3)
- [ ] `cargo test --workspace --features agent-memory-core/entity-graph,agent-memory-core/llm,agent-memory-server/entity-graph,agent-memory-server/llm,agent-memory-mcp/entity-graph` [guard] — the graph-feature suite is green (N3)
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` — 0 warnings, default features [guard] (N3)
- [ ] `cargo clippy --workspace --all-targets --features agent-memory-core/entity-graph,agent-memory-core/llm,agent-memory-server/entity-graph,agent-memory-server/llm,agent-memory-mcp/entity-graph -- -D warnings` [guard] — 0 warnings on the feature-gated code this spec adds (N3)
- [ ] `cargo fmt --all -- --check` — formatted [guard] (N3)

**Part B — measurement (spends judge calls; Part A must be green first):**

- [ ] `python3 specs/checks/g5-arm-verdict.py --reproduce-baseline` — the verdict script reproduces CLEAN +0.375 11/3/22 and ALL +0.350 13/4/23 from the on-record readings (R10)
- [ ] `bash specs/checks/26h-arms-dump.sh` — reader dump byte-identical to the on-record inputs; base_material identical across arms; every graph_material starts with its base_material; lane-h1 ≠ reader (R10, N1)
- [ ] `python3 specs/checks/g5-arm-verdict.py --arm lane-h1` — lane-h1 judged in both orders, complete (R11)
- [ ] `python3 specs/checks/g5-arm-verdict.py --arm lane-h2` — lane-h2 judged, or `IDENTICAL_TO` lane-h1 (R11)
- [ ] `python3 specs/checks/g5-arm-verdict.py --arm lane-h3` — lane-h3 judged, or `IDENTICAL_TO` lane-h1 (R11)
- [ ] `python3 specs/checks/26h-default-hops.py` — prints the gain/cost table and exits 0 iff `DEFAULT_HOPS` in `graph_retrieval.rs` equals the R12 rule applied to the three verdicts (R12)
- [ ] `[ "$(sha256sum < /projects/_tmp/g5-rerun/verdict.json | cut -d' ' -f1)" = "6f2d00f98294692f6225bcb42adf85b85ec6ea9be95ce3e3a3b7eca6dec45f7e" ]` — on-record baseline verdict not clobbered [guard] (N4)
- [ ] `[ "$(wc -l < /projects/_tmp/g5-rerun/order-readings.jsonl)" = "80" ]` — on-record readings not appended to [guard] (N4)

`26h-default-hops.py` must print one row per arm, with these columns: `arm`, `C_gain`, `C_W/L/T`, `A_gain`,
`A_W/L/T`, `identical_to`, `mean_graph_chars`, `mean_candidates`, `mean_candidates_capped`,
`mean_fanout_capped`, `mean_hub_items_skipped`, `lat_ms_mean`, `lat_ms_p95`, and `q_differs_from_h1`. It
also prints a `reader (on record)` row with C +0.375 and A +0.350. The cost columns come from the
`26h-arms-dump.sh` output, saved as `/projects/_tmp/g5-arms/dump-stats.tsv`.

**Prose criteria** (the worker pastes these raw, never summarised):

1. The **raw** baseline `verdict.json` (`cat /projects/_tmp/g5-arms/baseline-verdict.json`) and the **raw**
   `/projects/_tmp/g5-arms/lane-h{1,2,3}/verdict.json`.
2. The full `26h-default-hops.py` table and the resulting `DEFAULT_HOPS`, with the R12 clause that decided
   it.
3. The R2 wrong-version-first output and the fixed output, both pasted.
4. The control cases' raw test output: R1-CONTROL, R2-EMPTY, N1-CONTROL and R5a/b/c, including the
   counter values.
5. Test counts pasted raw, one line per test binary, **unsummed**.
6. If `DEFAULT_HOPS` stays 1, the report says so in one sentence and gives the best arm's CLEAN gain. That
   is a valid outcome, not a failure of the work.

---

## Guardrails

- **G1 — do NOT edit this spec.** If it is wrong, STOP and report it.
- **G2 — do NOT commit.** Leave work in the working tree.
- **G3 — do NOT weaken, skip or delete an existing test.** The only permitted edit to an existing test is
  adding the three R3 fields to `GraphLaneRetrieved`/`GraphLaneItem` struct literals, with hop-1 values.
- **G4 — do NOT regenerate a pinned fixture.** Never write to:
  - `/projects/_tmp/eg/g5-inputs.jsonl`
  - `/projects/_tmp/eval-questions.jsonl`
  - `/projects/_tmp/g5-rerun/order-readings.jsonl`

  `/projects/_tmp/g5-rerun/verdict.json` is only moved and restored by `g5-arm-run.sh`, sha-verified.
- **G5 — the live store is READ-ONLY.** All work runs on a `mktemp -d` copy under `/projects/_tmp/`. Never
  open `~/.local/share/amem*` or the host store. Never write into `/projects/_tmp/c48-corpus` itself: copy it.
- **G6 — report raw output, never summed totals.**
- **G7 — do NOT touch the query path's base retrieval** (N1), `17-order-parity.py`, or `entity_reader.rs`.
- **G8 — do NOT tune to the bar.** Cap defaults, `k_lane = 4`, the material format and the R12 rule are
  frozen here. If a number fails the bar, report it. **A measured negative is a result; an unmeasured lane
  is not.**
- **G9 — report a wrong premise rather than coding around it.** Example: `reader` dump not byte-identical
  to `g5-inputs.jsonl` → STOP. The harness cannot be trusted until that is explained.
- **G10 — quota.** If the Claude CLI reports a spend limit during Part B, stop. Report the exact reset time
  from the error text, and do not blind-retry. `17-order-parity.py` resumes from `READINGS`, so nothing is
  lost. A billing/payment error is reported to the user immediately.
- **G11 — no release build** (20–40 min on this host). The debug `entity_grade` is sufficient for
  `--dump-inputs`.
- **G12 — no destructive commands.** Never `rm -rf` anything. Scratch copies stay for the orchestrator.

### Error handling expectations

- An out-of-range `hops` is an **error**: `Err` in core, 400 on the route, and `{"error": …}` in MCP. It is
  never silently clamped, because a clamp turns a caller's wrong request into a plausible-looking answer.
- Every cap that drops something increments its `LaneStats` counter, and the route and MCP return `stats`.
  A capped result with zero counters is a defect: it looks like a complete answer.
- Graph-unavailable behaviour is unchanged: the route errors as today when the feature is disabled, and
  MCP fails open to an empty lane.
- `g5-arm-verdict.py` treats a missing pair as `INCOMPLETE` (exit 1), never as a zero score.
- `g5-arm-run.sh` aborts before running if the baseline sha256 does not match.

---

## Files to Modify

| File | Change |
|------|--------|
| `crates/core/src/graph_retrieval.rs` | `LaneConfig`, `LaneConfigError`, `LaneStats`, `DEFAULT_HOPS`, `graph_lane_items_with`; three label fields; ranking; `multihop_` tests (R1–R6, N2) |
| `crates/core/src/memory.rs` | `graph_lane_retrieve_with` + `GraphLaneOutcome`; trait method with an `Unsupported` default; delegating impl; `graph_lane_retrieve` delegates with hops=1 (R7) |
| `crates/server/src/routes/graph_lane.rs` | `hops` param, 400 on out-of-range, `hop`/`seed_count`/`path` per item, top-level `stats` (R8) |
| `crates/server/tests/integration_graph_lane_surface.rs` | add the `multihop_` tests (R8, N1) |
| `crates/mcp/src/tools.rs` | `hops` input, error on out-of-range, labels + `stats`, one description sentence (R9) |
| `crates/mcp/tests/graph_lane_hops.rs` | new (R9) |
| `crates/core/src/grade_gate.rs` | `build_lane_material` + the `lane_material_` test (R10) |
| `crates/core/examples/entity_grade.rs` | `--graph-arm reader\|lane-h1\|lane-h2\|lane-h3` (default `reader`, byte-identical); dump-mode stats lines (R10) |
| `specs/checks/g5-arm-verdict.py` | new, shared with specs 25 and 27 (R10) |
| `specs/checks/g5-arm-run.sh` | new, shared with specs 25 and 27 (R10) |
| `specs/checks/26h-arms-dump.sh` | new (R10) |
| `specs/checks/26h-default-hops.py` | new (R11, R12) |
| `crates/core/src/README.md` | one paragraph: multi-hop, the caps, `LaneStats`, `DEFAULT_HOPS` and how it was decided |

**Not modified:**
- `crates/core/src/search.rs` and `crates/server/src/routes/search.rs`
- `crates/core/src/entity_reader.rs` and `crates/core/src/entity_graph.rs`
- `specs/checks/17-order-parity.py`
- `deploy/hermes/agent-memory-pre.sh` (the hook gets `DEFAULT_HOPS` by omission)
- every `Cargo.toml`
- `crates/demo-repo/`