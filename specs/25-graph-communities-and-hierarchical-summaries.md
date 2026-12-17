# amem — spec-25: graph communities and hierarchical summaries
#: depends=- status=pending block=-

- **Project**: `/projects/amem`
- **Priority**: amem has the local (entity) half of GraphRAG and none of the global half — 0 community
  references in `crates/`. Global retrieval is the one regime where the literature documents graphs beating
  flat retrieval.
- **Status**: SPECIFIED — not yet dispatched · *(lifecycle: SPECIFIED → IN PROGRESS
  on dispatch → IMPLEMENTED — awaiting review → DONE after the orchestrator
  commits and updates HANDOFF.md)*
- **Source**: docs/04-development/2026-09-29-graph-production-readiness-and-graphrag-comparison.md §1 (row 1), §4 (item 2), §5 (2026-09-29)
- **Executor**: claude+sonnet (implement §Requirements exactly; do NOT commit; do NOT edit this spec)
- **Measured baseline**: G5 order-averaged +0.375 (40 questions) vs bar +0.50
- **Depends-On**:
  1. **spec-26 DONE.** This spec uses its `--graph-arm` flag, `g5-arm-run.sh` and `g5-arm-verdict.py`
     (including `--thematic`).
  2. **Phase 0 DONE by the orchestrator before dispatch.** The thematic question set must be built,
     committed and hashed. See Requirement R0. **This spec cannot be dispatched until
     `sha256sum -c specs/checks/25c-thematic-questions.sha256` passes.**
- **Split recommendation (strong)**: this is three implement-gate cycles. Run `spec-split` before
  dispatch, along these boundaries:
  - **Part A** = R1–R6 + R11: detection, determinism, incremental update, persistence, CLI, and the
    real-corpus incremental-cost measurement. No LLM calls.
  - **Part B** = R7–R9: summaries, the community reader, and the harness arms. This part makes about 261
    summary calls.
  - **Part C** = R10 + R12: judging and the decision. About 70 minutes of judge calls.

> **Current order-averaged G5: `+0.375` on 40 questions (11W/3L/22T on the 36-question CLEAN population;
> base 8.153 → graph 8.528). The frozen bar to change the query path is `+0.50`.**

---

## Verified Premises

Each premise is labelled CONFIRMED (read or run by the author on 2026-09-29, with `file:line`) or INFERRED.

- **CONFIRMED (run)**: `grep -rli communit crates/` returns **0 files**. Nothing exists to extend or
  conflict with.
- **CONFIRMED** `crates/core/Cargo.toml:46,53`: `graphrag-core = { version = "0.2.0",
  default-features = false, optional = true }`, enabled by the `entity-graph` feature. Its `leiden`
  feature is **not** enabled.
- **CONFIRMED — the bundled Leiden is REJECTED.** In
  `/usr/local/cargo/registry/src/index.crates.io-1949cf8c6b5b557f/graphrag-core-0.2.0/src/graph/leiden.rs`:
  - **the seed is dead.** `let mut _rng = match self.config.seed {…}` (lines 489-492) is never used.
  - **ties depend on hash order.** Neighbour communities are collected into a `HashSet`, and the best
    community wins by strict `>` (≈ lines 566-590). Ties therefore resolve by `RandomState` hash order.
  - **so does refinement.** Community ids come from `HashSet` iteration (≈ line 608), and the split
    component start node from `unvisited.iter().next()`.
  - **there is no hierarchy.** `hierarchical_leiden` stores only `level 0`, and `hierarchy` is never
    filled (≈ lines 509-541).
  - **no incremental API exists.**

  That fails determinism, hierarchy and incrementality at once. Detection is therefore reimplemented
  in-crate (Architecture).
- **CONFIRMED** `crates/core/Cargo.toml:34`: `petgraph` is a dependency. `rand` is a
  **dev-dependency only** (`Cargo.toml:75`), so a seeded shuffle must not use `rand` in library code.
- **CONFIRMED** `crates/core/src/store/redb_store.rs:1135-1182`: `replace_entity_graph` **replaces** the
  whole graph in one write transaction.
- **CONFIRMED** `crates/server/src/entity_graph_cli.rs:52-110`: `amem entity-graph load` rebuilds the
  graph from the full extraction cache every time.
- **What that means for this spec:** the entity graph itself has no incremental path today. Incremental
  community update must therefore be **diff-based**, comparing each entity's adjacency fingerprint to the
  previous build. It cannot be event-based.
- **CONFIRMED** `crates/core/src/store/schema.rs:100-140`: graph tables are separate redb tables, created
  on first open with no migration. New `COMMUNITY*` tables follow the same pattern.
- **CONFIRMED** `crates/server/src/config.rs:107-126`: `EntityGraphAction` is a clap subcommand enum
  (`Load`, `Status`) with an **absolute** `--data-dir`.
- **CONFIRMED (run)**: the graph is 8627 entities and 14335 relations over 1187 items, in 391 connected
  components. The largest holds 7880 entities; 226 are isolated. Items per relation average 1.00. Relation
  `strength` is saturated: 75.6% of values sit at 0.8–0.9.
- **CONFIRMED (run) — cost scale, from a reference single-seed Louvain in Python** over the same graph,
  with edge weight = evidence item count (the script is kept at
  `/projects/_tmp/spec25-premise.q8rrbt/louvain_est.py`):
  - **L0:** 2391 communities; modularity 0.537; 9 passes; 0.2 s.
  - **L1** (aggregating L0): 761 communities.

  | min entities to summarise | L0 | L1 | total summaries (≈ LLM calls) | items covered by L0 summaries |
  |---|---|---|---|---|
  | 3 | 1244 | 442 | 1686 | 1173/1187 |
  | 8 | 133 | 230 | 363 | 1036/1187 |
  | **10 (chosen)** | **83** | **178** | **261** | 994/1187 |
  | 20 | 19 | 64 | 83 | 845/1187 |

  **INFERRED**: the Rust implementation's exact counts will differ. Detection is cheap (well under a
  second), so **cost is the summary calls**. It is estimated at about 261 calls for a full build.
- **CONFIRMED** `crates/core/src/grade_gate.rs:64-98` and `crates/core/examples/entity_grade.rs:126`: G5
  materials use BM25 `top_k = 5` as the base arm. The G5 questions (`/projects/_tmp/eval-questions.jsonl`,
  40 lines, `{gold_key, question}`) are **fact lookup**: each is generated from one gold item. **They are
  not the regime this spec targets.**
- **CONFIRMED** `specs/checks/17-order-parity.py:51-53, 164-166, 195`: the instrument reads `id`, `question`,
  `gold`, `base_material` and `graph_material` from `INPUTS`. It uses `gold` as the judge's REFERENCE. A
  thematic set in that shape is therefore judged by the **same** instrument, unchanged.
- **CONFIRMED** `17-order-parity.py:259`: the verdict path is hard-coded. spec-26's `g5-arm-run.sh`
  protects the baseline, whose sha256 is `6f2d00f98294692f6225bcb42adf85b85ec6ea9be95ce3e3a3b7eca6dec45f7e`.
- **INFERRED**: `claude -p --output-format json` returns `total_cost_usd` and `usage` fields besides
  `result`. The summariser records them if present and prints `unavailable` otherwise. It never estimates
  them.

---

## Overview

A generic GraphRAG answers *corpus-wide* questions from community summaries: "what recurring failure
classes has the deploy pipeline had?" or "how did the approach to the graph evolve?". amem has no
communities, so it cannot. Every graph surface it has is local: entity → items, entity → one-hop relations.

**The regime, stated plainly.**
- **This spec is for thematic, corpus-wide synthesis questions**, whose answer spans several items across
  topics.
- **It is NOT for fact lookup.** The 40 G5 questions are fact lookup, and GraphRAG-Bench
  (arXiv:2506.05690) finds graphs help "hierarchical knowledge retrieval and deep contextual reasoning",
  not lookups.
- **It is NOT for "what did a specific prior turn say".** Selective Forgetting (arXiv:2608.28978) measured
  an entity graph falling from 0.911 to 0.607 on exactly those questions, because "decomposing a turn into
  entities discards the surface form".

The acceptance measurement is therefore a **frozen thematic question set** (R0). G5 is run only as a
no-harm control on the regime this spec is not for.

**The cost, stated plainly.** Microsoft-GraphRAG-class summarisation is the expensive part. LightRAG
(arXiv:2410.05779) is 94–98% cheaper precisely because it updates incrementally **without** recomputing
communities.
- **Full build:** detection is sub-second, but summaries are about **261 LLM calls** at the chosen
  10-entity floor (Verified Premises).
- **Incremental design:** warm-start local moving only around changed entities, and re-summarise only
  communities whose content hash changed.
- **Proof it is really incremental:** a criterion (R11) proves the incremental path regenerates fewer
  summaries than a full rebuild would for the same delta, and zero for a zero delta.

**The honest expectation.** LightRAG's own win rate drops from 72% to **48%** under corrected evaluation.
GraphRAG-Bench reports only +4.5% reasoning depth at 2.3× latency. The thematic set is small (20
questions), so a near-threshold number is the likely outcome.

**If the measurement fails the bar, the honest outcome is to NOT ship the lane and report the number — a
measured negative is a result; an unmeasured lane is not.** This spec serves nothing to the query path.
"Shipping" means a follow-up spec wiring communities into a route, the MCP tool or the hook, and that
follow-up may only be written if R12's decision is `SHIP`.

---

## Requirements

### Functional

- **R0 (Phase 0 — the orchestrator, not the implementer, builds and freezes the thematic set)**. The
  orchestrator builds, commits and hashes the set **before dispatch**:
  - **Files.** `specs/checks/25c-thematic-questions.jsonl` (20 lines) and
    `specs/checks/25c-thematic-questions.sha256`.
  - **Line format.** `{"id": <0..19>, "question": str, "gold_keys": [str, …], "reference": str}`.
  - **Construction rules:**
    1. **Question shape.** Each question requires synthesis across the corpus and has one of these forms:
       - "What recurring …"
       - "How did … evolve …"
       - "What are the main … across …"
       - "Which themes connect …"

       No question may be answerable from a single item.
    2. **Gold keys.** `gold_keys` has ≥ 3 item keys spanning ≥ 2 distinct first path segments (the text
       before the first `/`). All keys exist in `/projects/_tmp/c48-corpus`.
    3. **Reference.** `reference` is ≤ 120 words, written **only** from the gold items' content.
    4. **Blind to communities.** The set is built from item content alone, before any community code
       exists, so it is structurally blind to the communities.

  The anti-lookup check is R9(d). The implementer may not create, edit or re-hash either file; a failing
  check is a Phase-0 defect to report.

- **R1 (deterministic community detection — new module `crates/core/src/entity_community.rs`, feature
  `entity-graph`)**: `pub fn detect(entities, relations, cfg: &CommunityConfig) -> CommunityBuild`.

  **Config.** `CommunityConfig`:

  | field | default |
  |---|---|
  | `seed: u64` | `0x5EED_0025` |
  | `resolution: f64` | 1.0 |
  | `max_passes: usize` | 50 |
  | `levels: u8` | 2 |
  | `min_summary_entities: usize` | 10 |
  | `algo_version: u32` | 1 |

  **Algorithm.**
  1. **Graph.** Nodes are the normalised entity keys. The edge weight between u and v is the **sum of
     `items.len()` over every relation between u and v in either direction**, i.e. the evidence count. It
     is never `strength` (R4).
  2. **L0, Louvain local moving.** Nodes are visited in order `(splitmix64(seed ^ fnv1a64(key)), key)`.
     Each node moves to the neighbouring community with the largest modularity gain (with `resolution`)
     when that gain exceeds `1e-12`. Ties go to the community whose label sorts first. Passes repeat until
     no node moves, or `max_passes` is reached.
  3. **L0, refinement.** Any community whose induced subgraph is disconnected is split into its connected
     components. This is the Leiden well-connectedness guarantee, simplified.
  4. **L1.** The L0 communities are aggregated into weighted nodes, and steps 2–3 run over them.
  5. **Community ids.** `L{level}-{fnv1a64 over the sorted member keys, 16 hex digits}`. Ids are
     content-addressed, so an unchanged membership keeps its id across builds.
  6. **Hash functions.** `fnv1a64` and `splitmix64` are implemented locally in the module (about 10 lines
     each). **No `rand`, no `std::collections::hash_map::DefaultHasher`, and no `HashMap` iteration may
     influence output.**

  **Output.** `CommunityBuild { records: Vec<CommunityRecord>, node_state: BTreeMap<String, NodeState>,
  stats: CommunityStats }`, where:
  - `CommunityRecord { id, level, members: Vec<String> (sorted), items: Vec<String> (sorted union),
    parent: Option<String>, children: Vec<String>, summarisable: bool, input_hash: Option<u64>,
    summary: Option<String> }`
  - `NodeState { l0: String, fingerprint: u64 }`, where the fingerprint is `fnv1a64` over the entity's
    sorted `(neighbour, weight)` list plus its sorted `items`
  - `CommunityStats { mode, reason, entities, edges, dirty, nodes_evaluated, communities_l0,
    communities_l1, modularity_l0, modularity_l1, summarisable, hash_changed }`

- **R2 (determinism is a tested property, including the seed actually being used)**:
  - **Same input.** Identical inputs and `cfg` produce byte-identical `records`, including ids and hashes.
    This must hold regardless of the order of the `entities`/`relations` vectors.
  - **Seed is live.** Over seeds `0..32`, on a tie-heavy fixture (a 12-node ring of equal weights), at
    least two distinct partitions occur. **This is the control that fails on graphrag-core's dead
    `_rng`.**

- **R3 (incremental update)**: `pub fn update(prev: &CommunityBuild, entities, relations, cfg) ->
  CommunityBuild`.

  **When a full rebuild is forced.** If `cfg` (seed, resolution, levels, `algo_version`,
  `min_summary_entities`) differs from `prev`'s, `update` performs a full `detect`, with `mode = "full"`
  and `reason = "config-changed"`.

  **Otherwise** it runs with `mode = "incremental"`:
  1. **Dirty set.** An entity is dirty if it is new, or its fingerprint changed, or it neighbours a removed
     entity. Removed entities leave their communities.
  2. **Warm start.** Every surviving entity starts in its previous L0 community; new entities start as
     singletons.
  3. **Local moving from a queue.** The queue is initialised with `dirty ∪ neighbours(dirty)`, in the
     seeded order. When a node moves, its neighbours are enqueued if they are absent. `nodes_evaluated`
     counts the pops.
  4. **Refinement.** Only communities whose membership changed are refined.
  5. **L1.** L1 is recomputed from the new L0 aggregate. It is cheap: hundreds of nodes.
  6. **Summaries carried over.** Summaries attach to records whose `input_hash` equals a previous record's
     hash.
  7. **`hash_changed`.** It counts summarisable records whose `input_hash` appears in no previous
     summarisable record.

  `update` is deterministic: the same `prev` and the same inputs give the same output.

- **R4 (`strength` is not a weight)**: no code in `entity_community.rs` or `community_reader.rs` reads
  `RelationRecord::strength`. It is a max-kept LLM value, 75.6% saturated at 0.8–0.9, not a confidence.
  Evidence count is the observable weight.

- **R5 (persistence)**:
  - **New tables in `schema.rs`:**
    - `COMMUNITY`: id → bincode `CommunityRecord`
    - `COMMUNITY_NODE`: entity key → bincode `NodeState`
    - `COMMUNITY_META`: the key `"meta"` → bincode `{cfg, built_at_unix, mode}`
  - **New `RedbStore` methods** (feature `entity-graph`):
    - `replace_communities(&CommunityBuild, &CommunityConfig) -> Result<CommunityCounts>`, which clears
      and refills the three tables in **one** write transaction, like `replace_entity_graph`
    - `dump_communities() -> Result<Option<(CommunityBuild, CommunityConfig)>>`, which returns `None`
      when never built
    - `attach_summaries(&[(u64, String)]) -> Result<(usize, usize)>`, which returns `(attached,
      unmatched)` matched by `input_hash`

- **R6 (CLI)**: add `amem entity-graph communities --data-dir <ABS> [--full] [--seed N]
  [--dump-prompts <out.jsonl> --level 0|1] [--load-summaries <in.jsonl>]`.
  - **Default run.** Opens the store (refusing a relative path, exactly as `open_store` does),
    dumps the entity graph, and then:
    - runs `update` against `dump_communities()`; or
    - runs `detect` when nothing exists or `--full` is given, with `reason = "no-previous"` or
      `reason = "forced"` respectively.

    It then writes the result and reads it back.
  - **Output.** It prints `key<TAB>value` lines for every `CommunityStats` field plus `summarisable`,
    `summaries_cached`, `summaries_needed`, `wall_ms` and `verified`. It ends with
    `RUN OUTCOME: task=entity-graph-communities verdict=OK rc=0`.
  - **`--dump-prompts`** writes one line `{"id", "level", "input_hash", "prompt"}` per summarisable record
    **at that level** whose summary is missing. For L1 it also requires every summarisable child to
    already have a summary, and exits 1 naming the missing children otherwise.
  - **`--load-summaries`** reads `{"input_hash", "summary"}` lines and attaches them, printing
    `attached`/`unmatched`.
  - A community run with an empty entity graph prints `entities 0` and exits 0 with zero communities. It
    is not an error.

- **R7 (hierarchical summaries through the Claude CLI, cached by content hash)**:
  - **Prompt construction** is a pure `render_summary_prompt(record, entities, relations, children)` in
    `entity_community.rs`, using **this frozen template**:

    ```
    You summarise one community of a knowledge graph built from an engineering log.
    Write 80-150 words: what this group of entities is about, the main relationships between them, and any
    recurring problems or decisions. Use only the material below. Name concrete entities. No preamble.

    COMMUNITY {id} (level {level}, {n_members} entities, {n_items} items)
    ENTITIES:
    - [{TYPE}] {name}: {description, first 200 chars}          <- top 25 by item_degree desc, key asc
    RELATIONS:
    - {source} -> {target}: {description, first 150 chars}      <- top 25 intra-community by items.len() desc, edge_id asc
    CHILD SUMMARIES:                                            <- L1 only; children with summaries, id asc
    - {child id}: {child summary}
    ```

    `input_hash = fnv1a64(prompt bytes)`. Any change to the material therefore changes the hash, and a
    changed L0 summary cascades exactly to its L1 parent.
  - **`specs/checks/25c-summarise-via-claude.sh <prompts.jsonl> <summaries.jsonl>`** calls
    `claude -p <prompt> --model sonnet --allowedTools "" --output-format json` once per prompt.
    - It appends `{"input_hash", "summary", "wall_s", "total_cost_usd", "usage"}` per call. The last two
      fields are `null` when the CLI omits them.
    - It skips hashes already present, which makes it resumable.
    - It never retries a failed call more than once, and never blind-retries a quota error. It stops and
      prints the CLI's error text.
  - **`specs/checks/25c-build-communities.sh`** runs the two rounds on the scratch store
    `/projects/_tmp/communities/store`, copying `/projects/_tmp/c48-corpus` there with `cp -a` if absent:
    1. `communities --full`
    2. `--dump-prompts --level 0`, then summarise, then `--load-summaries`
    3. `--dump-prompts --level 1`, then summarise, then `--load-summaries`
    4. a final `communities` run, which must print `summaries_needed 0` and `hash_changed 0`

    It records the full-build cost to `/projects/_tmp/communities/build-cost.tsv`: detection `wall_ms`;
    per round: calls, total and mean `wall_s`, and the sum of `total_cost_usd` (or `unavailable`).

- **R8 (the community reader — new module `crates/core/src/community_reader.rs`, pure)**:
  `pub fn communities_for_query(query, records: &[CommunityRecord], cfg: &CommunityReaderConfig) ->
  (Vec<MatchedCommunity>, CommunityReaderStats)`.
  - **Terms.** Terms come from `entity_reader::query_terms` (the reader's stopwords). Only records with a
    `summary` are candidates.
  - **Matching.** A record matches when ≥ `min_terms` (default 2) distinct terms token-match its
    normalised summary or member keys.
  - **Ranking.** `(matched terms desc, level desc, members.len() desc, id asc)`, truncated to
    `max_communities` (default 3). Counters: `candidates`, `matched`, `capped`, `unsummarised_skipped`.
  - **Why `min_terms = 2`.** spec-27's measurement on this graph's relation text: `min_terms = 1` matched
    9/10 off-topic queries, while 2 matched 0/10.
  - **Material builder.** `grade_gate.rs` gains `build_community_material(base_material, matched) ->
    String`:

    ```
    base_material + "\n\nCOMMUNITY SUMMARIES:\n"
      + per match: "\n[community {id}; level {level}; {n} entities; {m} items]\n{summary}\n"
      + (none matched: "(none)\n")
    ```

- **R9 (harness arms)**: `entity_grade` gains `--graph-arm communities`, which reads the summarised
  `COMMUNITY` table from the given store copy, and `--questions-format thematic`, which reads the R0 file.
  - **Thematic dump.** The base arm is BM25 top-5 exactly as G5 builds it. `gold` is
    `reference + "\nGOLD ITEMS: " + gold_keys joined ", "`. `covered` is `true`. `gold_rank` is the rank of
    the first gold key found, else `null`.
  - **`specs/checks/25c-arms-dump.sh`** dumps four arms into
    `/projects/_tmp/g5-arms/<arm>/inputs.jsonl`, from `/projects/_tmp/communities/store` (summarised by
    R7): `reader` (G5), `communities` (G5), `thematic-reader` and `thematic-communities`. It asserts,
    loudly:
    - (a) the G5 `reader` dump `cmp`-matches `/projects/_tmp/eg/g5-inputs.jsonl`;
    - (b) within each question set, `base_material` is identical across arms;
    - (c) every `graph_material` starts with its `base_material`;
    - (d) **anti-lookup**: for every thematic question, the base top-5 contains fewer than all of its
      `gold_keys`. A failure is a Phase-0 defect → exit 1 and name the question id;
    - (e) at least one thematic question has ≥ 1 matched community, which proves the arm is live.

    It prints per-arm mean chars and mean matched communities, and appends to
    `/projects/_tmp/g5-arms/dump-stats.tsv`.

- **R10 (judge)**:
  - `bash specs/checks/g5-arm-run.sh communities`, for the G5 control
  - `bash specs/checks/g5-arm-run.sh thematic-reader` and
    `bash specs/checks/g5-arm-run.sh thematic-communities`, whose verdicts are computed with
    `g5-arm-verdict.py --arm <arm> --thematic`

  All three use the unchanged `17-order-parity.py`, both orders, and per-question averaging.

- **R11 (incremental cost, measured on the real corpus)**: `specs/checks/25c-incremental-cost.sh` runs on
  a fresh `mktemp -d` copy of `/projects/_tmp/c48-corpus` under `/projects/_tmp/`.
  1. Writes `held.jsonl`, which is `/projects/_tmp/entity-cache.jsonl` minus its **last 10 non-error
     lines**.
  2. Runs `amem entity-graph load` on it, then `communities --full`, and records the stats.
  3. Runs `amem entity-graph load` on the **full** cache, then `communities` (incremental), and records
     the stats.
  4. On a second fresh copy that already holds the held-out build's community tables (copied from step 2),
     loads the full cache and runs `communities --full`, then records the stats. This is what a
     non-incremental rebuild would cost for the same delta.
  5. Re-runs the incremental `communities` with no change, as the zero-delta control.

  It prints a table (`scenario, mode, dirty, nodes_evaluated, hash_changed, modularity_l0, modularity_l1,
  wall_ms`) and **exits 0 iff all of the following hold**:
  - `hash_changed(incremental) < hash_changed(full rebuild)` on the same delta;
  - `nodes_evaluated(incremental) < entities`;
  - `modularity_l0(incremental) ≥ modularity_l0(full) − 0.02`;
  - the zero-delta run has `hash_changed == 0` and `nodes_evaluated == 0`.

  **No LLM call is made.** `hash_changed` is the number of summaries a build would have to regenerate, and
  `build-cost.tsv` gives the measured mean cost per call.

- **R12 (the decision is a frozen rule)**. Let:
  - `T_c` and `T_r` be the thematic ALL gains for `thematic-communities` and `thematic-reader`;
  - `A_c` and `C_c` be the G5 ALL and CLEAN gains for `communities`.

  **`SHIP`** iff **all** hold:
  - `T_c ≥ 0.50`
  - `T_c ≥ T_r + 0.10`: communities must beat the graph context amem already has on this very regime,
    because they cost about 261 LLM calls that the reader does not
  - `A_c ≥ −0.10` and `C_c ≥ −0.10`: no harm, beyond noise, on the fact-lookup regime this spec is not for

  Otherwise the decision is **`DO-NOT-SHIP`**.

  `specs/checks/25c-decision.py` prints the table and each clause's truth. It writes
  `/projects/_tmp/g5-arms/communities-decision.json`, and exits 0 when all three verdicts are complete and
  the file matches the rule, whichever way it goes. The rule is frozen here.

### Non-Functional

- **N1 (the query path is untouched)**:
  - `crates/core/src/search.rs`, `crates/server/src/routes/**` and `crates/mcp/src/tools.rs` are unchanged.
  - Nothing in `memory.rs` changes.
  - No route, MCP tool or hook serves communities in this spec.
- **N2 (no new dependency, no manifest change)**: `fnv1a64` and `splitmix64` are local, and the thematic
  mode lives inside `entity_grade`. No `Cargo.toml` edit is needed.
- **N3 (gates)**: tests stay green with the count only going up. clippy (with `-D warnings`) and fmt stay
  at 0, on both default and graph features.
- **N4 (baseline protected)**: the `/projects/_tmp/g5-rerun/verdict.json` sha256 is unchanged, and
  `order-readings.jsonl` stays at 80 lines.

---

## Architecture

```mermaid
flowchart TD
    subgraph P0["Phase 0 — orchestrator, before dispatch"]
      TQ["25c-thematic-questions.jsonl (20) + .sha256"]
    end
    EG["ENTITY / RELATION (unchanged)"] --> D["entity_community::detect / update<br/>evidence-weighted Louvain + connectivity refinement<br/>seeded order, content-addressed ids"]
    PREV["COMMUNITY* tables (previous build)"] --> D
    D --> ST["replace_communities (one txn) + read-back"]
    ST --> PR["--dump-prompts L0 → claude (sonnet) → --load-summaries<br/>then L1 (includes child summaries)"]
    PR --> ST
    ST --> CR["community_reader::communities_for_query (≥2 terms, top 3)"]
    CR --> GM["entity_grade --graph-arm communities [--questions-format thematic]"]
    TQ --> GM
    GM --> J["g5-arm-run.sh → 17-order-parity.py (UNCHANGED)"]
    J --> DEC["25c-decision.py → SHIP / DO-NOT-SHIP"]
    D --> IC["25c-incremental-cost.sh: held-out-10 delta → hash_changed, nodes_evaluated, modularity"]
```

**Key decision: reimplement detection instead of enabling graphrag-core's `leiden`.** The bundled version
has an unused seed, `HashSet`-ordered tie-breaking, a single level and no incremental entry point (Verified
Premises). A determinism criterion can never pass on it. The in-crate version is an evidence-weighted
Louvain local-move phase, plus Leiden's connected-component refinement, with every iteration order derived
from `(splitmix64(seed ^ fnv1a64(key)), key)`.

- *Rejected:* full Leiden, with a refinement phase that merges within communities. It is more code for a
  guarantee that the connectivity split already provides at this scale.
- *Rejected:* label propagation. It is order-sensitive and oscillates, and has no modularity to report.

**Key decision: incremental = warm start + diff by fingerprint + content-hashed summaries.** The entity
graph is rebuilt wholesale by `entity-graph load`, so there is no event stream to follow. Diffing each
entity's adjacency fingerprint against `COMMUNITY_NODE` recovers the delta. Content-addressed community
ids and prompt hashes mean an unchanged community costs **zero** LLM calls, and a changed L0 community
costs exactly itself plus its L1 parent.

- *Rejected:* a nightly full rebuild that re-summarises everything. That is Microsoft-GraphRAG cost, about
  261 calls per night.
- *Rejected:* a full rebuild that re-summarises only changed hashes. Louvain's instability reshuffles many
  memberships on a small delta, which R11 measures as the comparison scenario.

**Key decision: weight = evidence item count, not `strength`** (R4). Strength is saturated and
uncalibrated. Evidence count is observable and is what `RelationRecord::items` already stores.

**Key decision: summarise only communities with ≥ 10 entities (83 L0 + 178 L1 ≈ 261 calls).**

| floor | summaries | L0 item coverage | trade-off |
|---|---|---|---|
| 3 | 1686 | 1173/1187 | ~6× the calls for +179 items of L0 coverage |
| **10** | **261** | **994/1187** | chosen |
| 20 | 83 | 845/1187 | drops a further 149 items |

L1 covers much of the remainder. The floor is a named config field, and changing it forces a full rebuild.

**Key decision: two levels, summarised bottom-up.** L1 prompts include child summaries. This is the
"hierarchical" in the title, and the GraphRAG pattern. More levels are out of scope: the L1 count (761) is
already small enough for the reader to rank.

**Key decision: measure on a frozen thematic set, with the existing reader as the comparator.** A
thematic gain alone could come from "any graph context helps synthesis". Requiring
`T_c ≥ T_r + 0.10` isolates what communities add over what amem already has.

**What this spec is not:**
- Not serving: no route, MCP tool or hook change, since shipping is a follow-up gated by R12.
- Not multi-hop (spec-26) and not relation matching (spec-27).
- Not a change to entity extraction or `entity-graph load`.
- Not a nightly job: scheduling is a follow-up if R12 is `SHIP`.

---

## TDD Contract

All new tests are named `community_*`; there are no prior `community` references anywhere in `crates/`.
Core tests are in `entity_community.rs` / `community_reader.rs` / `grade_gate.rs`. CLI tests are in the new
file `crates/server/tests/integration_entity_graph_communities.rs`. That file drives the built binary via
`env!("CARGO_BIN_EXE_amem")`, on stores under `_tmp/` built with `replace_entity_graph`.

| id | test | given | expects |
|----|------|-------|---------|
| R1 | `community_two_cliques_joined_by_one_edge_split_in_two` | two 5-cliques, one bridge edge | exactly 2 L0 communities, one per clique |
| R1-CONTROL a | `community_single_clique_is_one_community` | one 6-clique | 1 community. **Catches over-splitting.** |
| R1-CONTROL b | `community_disconnected_nodes_never_share_a_community` | 6 entities, 0 relations | 6 singleton communities. **Catches ignoring edges / merging everything.** |
| R1-PROP | `community_every_community_is_connected` | a fixed 200-node graph (a deterministic generator in the test) | every L0 and L1 community's induced subgraph is connected |
| R2 | `community_identical_across_runs_and_input_permutations` | the fixed 200-node graph; inputs in original, reversed and a fixed-shuffled order; 2 runs each | all 6 `records` vectors byte-identical, including ids and `input_hash` |
| R2-SEED | `community_seed_is_used` | a 12-node equal-weight ring; seeds 0..32 | ≥ 2 distinct partitions. **Fails on a dead seed.** |
| R3 | `community_incremental_leaves_an_untouched_component_unevaluated` | two disconnected 30-node components; `prev = detect`; add one entity + edge inside component A | `nodes_evaluated ≤ 30 + 1`; every component-B record byte-identical (same id, same hash); `mode == "incremental"` |
| R3-ZERO | `community_incremental_zero_delta_changes_nothing` | `update(prev, same inputs)` | `dirty == 0`, `nodes_evaluated == 0`, `hash_changed == 0`, records identical |
| R3-DET | `community_incremental_is_deterministic` | the same `prev` + delta, twice | identical |
| R3-CFG | `community_config_change_forces_full` | `prev` built with seed 1; update with seed 2 | `mode == "full"`, `reason == "config-changed"` |
| R4 | `community_weight_is_evidence_not_strength` | the same graph with all strengths permuted | identical partition |
| R7 | `community_input_hash_tracks_content_not_order` | the same community twice with inputs reordered; then one member description changed | same hash; then a different hash |
| R7-L1 | `community_l1_prompt_requires_child_summaries` (CLI test) | `--dump-prompts --level 1` before L0 summaries are loaded | exit 1; stderr names the missing children |
| R6 | `community_cli_full_then_zero_delta` (CLI test) | a seeded store; run `communities` twice | first run: `mode full`, `reason no-previous`, `verified true`. Second run: `mode incremental`, `hash_changed 0`, `nodes_evaluated 0` |
| R6-REL | `community_cli_refuses_relative_data_dir` (CLI test) | `--data-dir rel/path` | exit 2, `FATAL` names the path |
| R6-LOAD | `community_cli_load_summaries_attaches_by_hash` (CLI test) | a summaries file with 1 matching and 1 unknown hash | `attached 1`, `unmatched 1` |
| R8 | `community_query_matches_two_summary_terms` | summaries "deploy rollback cron…" and "tantivy index…"; query "rollback cron failures" | the first matched; `matched_terms` has ≥ 2 entries |
| R8-CONTROL | `community_single_term_query_matches_nothing` | query "rollback" | no match. **Catches `min_terms = 1`.** |
| R8-UNSUM | `community_unsummarised_records_are_skipped_and_counted` | a matching record without a summary | not returned; `unsummarised_skipped == 1` |
| R8-MAT | `community_material_starts_with_base_and_says_none_when_empty` | a base string; 2 matches, then 0 | starts with base; contains both headers; the empty case ends with `(none)\n` |

**R3 is the acceptance test.** The plausible implementation that satisfies "incremental" in appearance
only runs `detect` from scratch inside `update`, then carries summaries over by hash. It passes R3-ZERO,
because a deterministic full rebuild of identical input gives identical output, and it passes R3-DET. Only
`nodes_evaluated` exposes it.

The implementer must:
1. **Write that version first.** `update` calls `detect(...)` and sets `mode = "incremental"`.
2. **Run `community_incremental_leaves_an_untouched_component_unevaluated` and watch it fail on
   `nodes_evaluated`.**
3. **Implement the warm-start queue, re-run, and paste both outputs.**

**R2-SEED is the second one to watch.** An implementation that sorts nodes by key and never uses `seed`
passes R2 perfectly. It is deterministic, but its "fixed seed" is decorative, exactly graphrag-core's
defect.

---

## Exit Criteria

**Before dispatch (orchestrator, Phase 0):**

- [ ] `sha256sum -c specs/checks/25c-thematic-questions.sha256` — the thematic set exists and is frozen (R0)

**Part A — detection, incremental update, persistence, CLI (no LLM calls):**

- [ ] `cargo test -p agent-memory-core --features entity-graph --lib community_ 2>&1 | grep -qE "^test result: ok\. [1-9]"` — detection, controls, determinism, seed, incremental, hash, reader, material (R1–R4, R7, R8)
- [ ] `cargo test -p agent-memory-server --features entity-graph --test integration_entity_graph_communities community_ 2>&1 | grep -qE "^test result: ok\. [1-9]"` — CLI full/zero-delta, relative path, load-summaries, L1 ordering (R6, R7)
- [ ] `test -f crates/core/src/entity_community.rs && test -f crates/core/src/community_reader.rs && ! grep -nE "\.strength|DefaultHasher|rand::" crates/core/src/entity_community.rs crates/core/src/community_reader.rs` — both modules exist, and neither uses strength as a weight, the platform hasher, or rand. The `test -f` stops a missing file from passing vacuously (grep exits 2, which `!` would turn into 0) (R2, R4)
- [ ] `git diff --quiet -- crates/core/src/search.rs crates/server/src/routes/search.rs` — base retrieval untouched [guard] (N1)
- [ ] `git diff --quiet -- crates/server/src/routes crates/mcp/src/tools.rs crates/core/src/memory.rs deploy/hermes` — no serving surface changed [guard] (N1)
- [ ] `git diff --quiet -- specs/checks/17-order-parity.py specs/checks/25c-thematic-questions.jsonl crates/core/src/entity_reader.rs crates/core/src/entity_graph.rs Cargo.toml crates/core/Cargo.toml crates/server/Cargo.toml crates/mcp/Cargo.toml` — the instrument, the frozen set, the reader and every manifest are untouched [guard] (N2)
- [ ] `cargo test --workspace` — the default-feature suite is green [guard] (N3)
- [ ] `cargo test --workspace --features agent-memory-core/entity-graph,agent-memory-core/llm,agent-memory-server/entity-graph,agent-memory-server/llm,agent-memory-mcp/entity-graph` [guard] — the graph-feature suite is green (N3)
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` — 0 warnings [guard] (N3)
- [ ] `cargo clippy --workspace --all-targets --features agent-memory-core/entity-graph,agent-memory-core/llm,agent-memory-server/entity-graph,agent-memory-server/llm,agent-memory-mcp/entity-graph -- -D warnings` [guard] — 0 warnings on the feature-gated code (N3)
- [ ] `cargo fmt --all -- --check` — formatted [guard] (N3)
- [ ] `bash specs/checks/25c-incremental-cost.sh` — on the real corpus with a held-out 10-item delta: incremental regenerates fewer summaries than a full rebuild, evaluates fewer nodes than exist, and stays within 0.02 modularity; zero delta regenerates 0 (R3, R11)

**Part B — summaries and arms (about 261 summary calls):**

- [ ] `bash specs/checks/25c-build-communities.sh` — two summary rounds complete; the final run prints `summaries_needed 0` and `hash_changed 0`; `build-cost.tsv` written (R7)
- [ ] `bash specs/checks/25c-arms-dump.sh` — the G5 reader dump is byte-identical to the record; base identical across arms; append-only; thematic anti-lookup holds; the communities arm is live (R9)

**Part C — measurement and decision (judge calls):**

- [ ] `python3 specs/checks/g5-arm-verdict.py --arm communities` — G5 no-harm control judged in both orders (R10)
- [ ] `python3 specs/checks/g5-arm-verdict.py --arm thematic-reader --thematic` — the thematic comparator is judged (R10)
- [ ] `python3 specs/checks/g5-arm-verdict.py --arm thematic-communities --thematic` — the thematic target is judged (R10)
- [ ] `python3 specs/checks/25c-decision.py` — prints the table and each R12 clause; `communities-decision.json` matches the frozen rule (R12)
- [ ] `[ "$(sha256sum < /projects/_tmp/g5-rerun/verdict.json | cut -d' ' -f1)" = "6f2d00f98294692f6225bcb42adf85b85ec6ea9be95ce3e3a3b7eca6dec45f7e" ]` — on-record verdict not clobbered [guard] (N4)
- [ ] `[ "$(wc -l < /projects/_tmp/g5-rerun/order-readings.jsonl)" = "80" ]` — on-record readings untouched [guard] (N4)

`25c-decision.py` prints rows for `reader (G5, on record)`, `communities (G5)`, `thematic-reader` and
`thematic-communities`, with these columns: `n`, `base`, `graph`, `gain`, `W/L/T`, `C_gain` (G5 rows only)
and `mean_graph_chars`. It then prints each R12 clause with its truth value and the decision.

**Prose criteria** (the worker pastes these raw, never summarised):

1. The raw baseline `verdict.json` (`/projects/_tmp/g5-arms/baseline-verdict.json`), plus the raw
   `verdict.json` of `communities`, `thematic-reader` and `thematic-communities`.
2. **The build and update cost**, both raw:
   - `build-cost.tsv`: detection `wall_ms`; per round: calls, total and mean `wall_s`, and cost or
     `unavailable`
   - the `25c-incremental-cost.sh` table: held-out build, incremental, full rebuild and zero-delta rows

   From these, one line each: "full build = N calls", "incremental update for a 10-item delta = M calls
   (vs K for a full rebuild)".
3. The `25c-decision.py` table and the decision.
4. The R3 wrong-version-first output and the fixed output, pasted.
5. The control cases' raw test output: R1-CONTROL a/b, R2-SEED, R3-ZERO, R8-CONTROL and R8-UNSUM.
6. Test counts pasted raw, one line per binary, **unsummed**.
7. If the decision is `DO-NOT-SHIP`, say so in one sentence with `T_c` and `T_r`. That is a valid outcome,
   and the follow-up serving spec is then not written.

---

## Guardrails

- **G1 — do NOT edit this spec.** If it is wrong, STOP and report it.
- **G2 — do NOT commit.** Leave work in the working tree.
- **G3 — do NOT weaken, skip or delete an existing test.**
- **G4 — do NOT regenerate a pinned fixture.** Never write to:
  - `specs/checks/25c-thematic-questions.jsonl` or its `.sha256` (Phase-0 artefacts)
  - `/projects/_tmp/eg/g5-inputs.jsonl`
  - `/projects/_tmp/eval-questions.jsonl`
  - `/projects/_tmp/entity-cache.jsonl`
  - `/projects/_tmp/g5-rerun/*`, except via `g5-arm-run.sh`'s sha-verified move and restore
- **G5 — the live store is READ-ONLY.** Every build runs on a copy under `/projects/_tmp/`:
  `/projects/_tmp/communities/store`, or a `mktemp -d` for `25c-incremental-cost.sh`. Never open
  `~/.local/share/amem*` or the host store. Never write into `/projects/_tmp/c48-corpus` itself.
- **G6 — report raw output, never summed totals.**
- **G7 — do NOT touch the query path** (N1): no route, MCP, hook, `memory.rs` or `search.rs` change. Serving
  communities is a follow-up that R12 must first allow.
- **G8 — do NOT tune to the bar.** These are all frozen:
  - the prompt template
  - `min_summary_entities = 10`
  - `min_terms = 2`
  - `max_communities = 3`
  - the seed
  - the 20-question set
  - the R12 rule

  **A measured negative is a result; an unmeasured lane is not.**
- **G9 — report a wrong premise rather than coding around it.** Examples: the reader dump not
  byte-identical; an anti-lookup failure in the thematic set; a real-corpus `nodes_evaluated` equal to the
  entity count.
- **G10 — quota and cost.** Summaries (about 261) and judging (about 70 minutes) spend the Anthropic quota.
  On a spend-limit error:
  - stop, report the exact reset time from the error text, and do not blind-retry or shrink scope;
  - both scripts are resumable.

  A billing/payment error goes to the user immediately.
- **G11 — no release build; no destructive commands.** Debug builds of `amem` and `entity_grade` suffice.
  Never `rm -rf`; scratch stores are left for the orchestrator.

### Error handling expectations

- `--dump-prompts --level 1` with unsummarised L0 children is an **error** (exit 1, naming them), never a
  prompt built on missing child summaries. A missing summary silently changes the hash, and with it the
  cost accounting.
- `replace_communities` is one transaction, and the CLI reads it back. A read-back mismatch is `FATAL`,
  exit 1.
- A config mismatch always forces `mode full` with a `reason`. It is never silently incremental on a
  different configuration.
- The summariser records a failed call's error text and exits non-zero. It never writes an empty summary.
- `g5-arm-verdict.py` treats a missing pair as `INCOMPLETE`, never as a zero score.

---

## Files to Modify

| File | Change |
|------|--------|
| `crates/core/src/entity_community.rs` | new: config, detect, update, fingerprints, fnv1a64/splitmix64, prompt render, `community_` tests (R1–R4, R7) |
| `crates/core/src/community_reader.rs` | new: `communities_for_query` + tests (R8) |
| `crates/core/src/lib.rs` | `pub mod entity_community;` and `pub mod community_reader;`, **each** preceded by its own `#[cfg(feature = "entity-graph")]` (the pattern at `lib.rs:68-81`) |
| `crates/core/src/store/schema.rs` | `COMMUNITY`, `COMMUNITY_NODE`, `COMMUNITY_META` (R5) |
| `crates/core/src/store/redb_store.rs` | `replace_communities`, `dump_communities`, `attach_summaries` (R5) |
| `crates/core/src/grade_gate.rs` | `build_community_material` + test (R8) |
| `crates/core/examples/entity_grade.rs` | `--graph-arm communities`, `--questions-format thematic` (R9) |
| `crates/server/src/config.rs` | `EntityGraphAction::Communities { … }` (R6) |
| `crates/server/src/entity_graph_cli.rs` | `run_communities` (R6) |
| `crates/server/tests/integration_entity_graph_communities.rs` | new (R6, R7) |
| `specs/checks/25c-summarise-via-claude.sh` | new (R7) |
| `specs/checks/25c-build-communities.sh` | new (R7) |
| `specs/checks/25c-arms-dump.sh` | new (R9) |
| `specs/checks/25c-incremental-cost.sh` | new (R11) |
| `specs/checks/25c-decision.py` | new (R12) |
| `crates/core/src/README.md`, `crates/core/src/store/README.md` | a paragraph each: communities, incremental update, cost, tables |
| `specs/checks/25c-thematic-questions.jsonl` + `.sha256` | **Phase 0, orchestrator only** — the implementer never writes them (R0) |

**Not modified:**
- `crates/core/src/search.rs`, `crates/core/src/memory.rs` and `crates/core/src/entity_reader.rs`
- `crates/core/src/entity_graph.rs` and `crates/core/src/graph_retrieval.rs`
- `crates/server/src/routes/**` and `crates/mcp/**`
- `deploy/**`
- `specs/checks/17-order-parity.py`
- the spec-26 scripts (used, not edited)
- every `Cargo.toml`
- `crates/demo-repo/`