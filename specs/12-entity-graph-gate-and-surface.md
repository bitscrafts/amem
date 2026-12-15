# amem — spec-12: the entity-graph lane's own gate, its judge population, and its opt-in surface
#: depends=- status=pending block=-

- **Project**: `/projects/amem`
- **Priority**: the lane the user's original idea produced is implemented and measured, but its
  tests are ungated, its graded-answer harness reports a confounded denominator, and no caller can
  reach it. Each of the three is a small, independently checkable change.
- **Status**: SPECIFIED — not yet dispatched *(lifecycle: SPECIFIED → IN PROGRESS on dispatch →
  IMPLEMENTED — awaiting review → DONE after the orchestrator commits and updates HANDOFF.md)*
- **Source**: the 2026-09-26 review of the entity-graph lane (register `C104`–`C107`) and the
  `/projects/amem/HANDOFF.md` "day 5 wire behind its own flag" item.
- **Depends-On**: none. Builds on the lane's committed state (`d15f416`) **plus** the working-tree
  changes listed under "Working tree at dispatch".

---

## Verified Premises

Every claim below was checked by reading the code or running the command, on 2026-09-26.

- `crates/core/src/lib.rs:67` — `pub mod entity_graph;` is **not** feature-gated, so its 9 unit
  tests compile and run in the default suite.
- `crates/core/src/lib.rs:68-69` and `:70-71` — `entity_graph_io` and `entity_reader` **are**
  `#[cfg(feature = "entity-graph")]`-gated.
- Measured: `cargo test --workspace` → **425 passed / 0 failed / 2 ignored**, and
  `grep -c 'entity_reader::tests' ` over its output = **0**. The lane's reader contract is
  therefore completely unguarded today.
- Measured: `cargo test -p agent-memory-core --lib --features entity-graph,llm` → **152 passed**,
  including all **12** `entity_reader::tests::*`.
- Measured: `cargo test -p agent-memory-core --features entity-graph` **fails to compile** —
  `crates/core/src/consolidate.rs:2160` imports `tag_conflict_pair`, gated `#[cfg(feature = "llm")]`
  at `:658`.
- Measured: `cargo test -p agent-memory-core --features entity-graph,llm` **fails to compile** —
  `crates/core/examples/precision_viability.rs:20` and `examples/synthesis_probe.rs:32` import
  `FastEmbedEmbedder`, which is gated behind `fastembed-onnx` (`crates/core/src/embedder.rs:115`),
  and those two examples declare **no** `required-features` (contrast `crates/core/Cargo.toml:100-124`,
  where every entity example does).
- `xtask/src/main.rs:20` — `const USAGE`, `:23` — `const TASKS = ["dead-code", "lint", "fmt",
  "usage-check", "ci"]`; `run_usage_check` (`:41-80`) enforces parity **in both directions**, so a new
  task requires editing BOTH constants or `cargo xtask usage-check` fails.
- `xtask/src/` contains **no** `cargo test` invocation (`grep -rn "cargo test" xtask/src` → nothing),
  so `cargo xtask ci` never runs the suite.
- `crates/core/examples/entity_grade.rs` (HEAD `d15f416`) already builds both arms from the **same**
  retrieved items and cancels order effects by swapping A/B on alternate questions; the judged path
  reports **one** gate over all judged questions.
- `crates/server/src/config.rs:188-194` — the flag pattern to mirror:
  `#[arg(long = "concept-graph", env = "AGENT_MEMORY_CONCEPT_GRAPH", default_value_t = true, action = clap::ArgAction::Set)] pub concept_graph_enabled: bool`.
- `crates/server/src/routes/mod.rs:73-96` — protected routes are registered **before**
  `.layer(middleware::from_fn_with_state(.., bearer_auth))`; `/v1/health` is registered after it and
  is therefore unauthenticated.
- `crates/core/src/store/redb_store.rs:1191` `dump_entity_graph()`, `:1220` `entity_graph_counts()`,
  `:1251` `expand_entity_graph(keys, limit)`; tables declared in `crates/core/src/store/schema.rs:126`.
- Measured on the working tree at dispatch: `cargo xtask lint` → `verdict OK findings=0` and
  `cargo xtask fmt` → `verdict OK`.
- Measured: ollama-cloud is at **100.0%** of its weekly quota (`https://ollama.com/api/usage`), so no
  acceptance step in this spec may depend on an ollama-cloud call.

### Working tree at dispatch (not a premise to "clean up")

The tree already carries uncommitted work from an aborted implementation run:
`entity_extract_corpus.rs` (only **successful** cache records are skipped on resume — a correctness
fix), `entity_load.rs` (two `sort_by_key` clippy fixes) and `entity_grade.rs` (the population/CLEAN
table and per-question confound labelling). **Verify that work against these requirements, keep what
satisfies them, complete what is missing, and do NOT revert working code in order to rewrite it.**
Nothing here is committed; the orchestrator commits after review.

---

## Overview

The entity/relation lane — the LLM-extracted, typed GraphRAG artifact built from amem's own corpus —
is real and additive: 7,553 entities and 12,448 relations materialised in redb, a reader that turns a
query into typed context (never into a query rewrite), and a G4 measurement that the graph holds
information BM25 alone does not (71.1% of returned relations are cross-item, against a 25% bar).

Three gaps stand between "implemented" and "shippable":

1. **Its tests do not run under any gate.** `entity_reader`'s 12 unit tests are behind a cargo
   feature that neither `cargo test --workspace` nor `cargo xtask ci` ever enables, and xtask has no
   test task at all. The lane's contract is enforced by nothing.
2. **Its graded-answer harness measures a confounded population.** The G5 gate ("does adding graph
   context improve an answer, `mean(graph) - mean(base) >= +0.5` on a 0–10 scale) was, until the
   in-flight fix, computed over every judged question — including questions whose gold item the graph
   holds nothing for (measured: 8 of 40) and questions whose gold item retrieval already fails
   (measured: 4 of 40). A gain measured over a population the artifact could not help is not the
   artifact's gain.
3. **Nothing can reach it.** There is no flag and no surface; the only entry point is a set of
   `examples/`.

This spec closes those three, and nothing else. It wires the lane **opt-in and default-off**, behind
its own flag and its own read-only route, structurally outside the ranking path.

---

## Definition of done — what "the graph RAG works" means here

The user's acceptance for this spec is *"by the end of this spec we should have amem graph rag
working"*. That is defined, concretely and without an LLM in the loop, as:

1. the graph is a first-class artefact of the shipped binary — `amem entity-graph load <cache>` and
   `amem entity-graph status`, the latter reporting entities, relations **and coverage**
   (items with at least one entity / items in `ITEMS`);
2. with `AGENT_MEMORY_ENTITY_GRAPH=true`, a **running** `amem` answers
   `GET /v1/memory/:topic/graph-context?q=<real query>` with the reader's real typed context
   (named entities, their descriptions, and the typed relations among them) — demonstrated over
   HTTP against a real store, not described;
3. with the flag false the same service refuses that route (404) and its search behaviour is
   **bit-identical** to the pre-change build — the lane is reachable *and* structurally outside
   ranking;
4. the graded-answer harness states the population it speaks about and reports the G5 gate on
   CLEAN. **The verdict itself is the orchestrator's measurement, not this spec's deliverable** —
   if G5 fails, the graph still "works" as an opt-in, correct, gated artifact and the honest
   conclusion is that it is not worth a per-query call; that outcome must be reported, never
   massaged. What the spec forbids is a graph that *cannot be exercised at all*.

This makes the deliverable verifiable end-to-end **without** an LLM judgement, which matters because
ollama-cloud is at 100% of its weekly quota and no acceptance step may depend on it.

---

## Requirements

### Functional

**R1 — the lane's tests run under a task that fails closed.**
Add a `test` task to xtask:
- listed in **both** `USAGE` and `TASKS` (`xtask/src/main.rs:20,23`) so `cargo xtask usage-check` passes;
- it runs **two** invocations and requires both to be green:
  1. `cargo test --workspace` (the default suite — proves the workspace is unchanged);
  2. `cargo test --workspace --all-features` (the widest run that compiles the feature-gated lane —
     measured green today);
- **anti-vacuity, mandatory**: if the feature-scoped run's output contains **no**
  `entity_reader::tests::` line (i.e. the lane's tests did not compile or did not run), the task
  **exits non-zero** with a message naming the feature combination as the cause. A run in which the
  lane's tests silently did not execute must never be reported as green.
- forwards extra CLI args to the feature-scoped run, so a failing selection can be reproduced
  (`cargo xtask test -- --test integration_entity_graph_surface`);
- **fails closed** if `cargo` cannot be started (the C66 rule already stated inside `run_lint`: a
  gate that cannot start must not read as a pass);
- prints a one-line summary per invocation plus a final verdict line, in the existing
  `task`/`verdict` shape;
- is invoked by `cargo xtask ci` (which becomes usage-check → lint → fmt → dead-code → test).

**R2 — the graded-answer harness states the denominator it is allowed to speak about.**
In `crates/core/examples/entity_grade.rs`:
- compute, per question, whether the gold item's key is **covered** in the materialised graph
  (an item is covered when at least one entity in `dump_entity_graph()` carries that key in its
  `items`);
- print a population table: `questions`, `gold retrieved in top-k`, `gold graph-covered`,
  **`CLEAN (retrieved AND covered)`**, each as `n/total (pct)`;
- compute and print the gate **on CLEAN**, with the verdict line;
- print the all-judged number **separately**, explicitly labelled as confounded, and **never**
  labelled `VERDICT`;
- mark each judged line that is not CLEAN as `(confounded: not CLEAN)`;
- print a warning in the existing "fewer than half" shape when `CLEAN * 2 < total`;
- before any judge call, print the resolved judge configuration — `base_url` **host only** (never the
  key), `model`, and `top_k` — so a run's provider is visible in its own artifact;
- `--dry` makes **zero** judge calls, and that must remain true after these changes.

**R3 — the lane is reachable, opt-in, and structurally outside ranking.**
- A flag `--entity-graph` / env `AGENT_MEMORY_ENTITY_GRAPH`, `default_value_t = false`, mirroring
  `concept_graph_enabled` (`crates/server/src/config.rs:188-194`).
- A read-only route `GET /v1/memory/:topic/graph-context?q=<query>&k=<n>` registered **before** the
  auth `.layer(...)` (`crates/server/src/routes/mod.rs:73-84`), returning JSON:
  `{"query":..., "graph":"ok"|"empty", "entities":[{"name","type","description","matched_terms"}],
  "relations":[{"source","target","description","strength"}], "unmatched_terms":[...]}`.
  - flag **off** → HTTP **404** with a JSON body naming the flag (`AGENT_MEMORY_ENTITY_GRAPH`);
  - flag **on**, store holds **no** entities → HTTP 200 with `"graph":"empty"` and **zero** entities
    (never fabricated context, never a panic);
  - flag **on**, graph loaded → the reader's real context, ordered deterministically.
- The graph must be loadable into the store the service serves, from the **deployed binary** — not
  from a repo script (the C85 rule: a scheduled/ops action must be a subcommand of the already
  deployed artefact; C84 measured a repo script 8 hours stale, publishing a retracted label). Add
  `amem entity-graph load <cache.jsonl> [--report]` and `amem entity-graph status`, whose `status`
  prints the counts read back from the tables, and whose `load` is idempotent (loading the same cache
  twice yields identical counts).
- **Who turns it on, exactly**: an operator (a) builds the binary with `--features entity-graph,llm`,
  (b) runs `amem entity-graph load <cache.jsonl>`, (c) sets `AGENT_MEMORY_ENTITY_GRAPH=true` on the
  service. Nothing in `deploy/` changes in this spec — enabling it in production is a separate,
  human decision **after** a G5 measurement, exactly as the design says.

**R5 — `status` reports coverage, not just counts.**
`amem entity-graph status` prints: entities, relations, isolated entities, **items with at least one
entity**, **items in `ITEMS`**, and coverage as `covered/items (pct)`. Coverage is computed from the
store (an item is covered when ≥ 1 entity carries its key in `ENTITY_BY_ITEM`), not from the cache
file. A status that reports entity counts while hiding how much of the corpus is missing is the
"counter that cannot see the defect" trap this project has already paid for.

**R6 — the end-to-end proof is part of the implementation, not a story.**
Provide a single command that exercises the whole path against the real store and prints raw output:
`bash specs/checks/12-e2e-graph-rag.sh [data_dir]` which
(a) builds release with `--features entity-graph,llm`,
(b) runs `amem entity-graph load <cache>` then `status`,
(c) starts the service on a **spare port** against that store with
    `AGENT_MEMORY_ENTITY_GRAPH=true`, waits for `/v1/health`, and
(d) prints the HTTP body of `GET /v1/memory/workspace/graph-context?q=<query>` for three real
    queries, then repeats (c)–(d) with the flag **false** to show the 404 refusal, and finally
    captures `GET /v1/memory/workspace/search?q=<query>` in both runs.

    The cross-process search comparison is **informational, not gating** — and that is a measured
    correction to this requirement, not a relaxation. Two separate `amem` processes serving the same
    on-disk store return the top-10 for the same query in a **different order** (scores differ from
    the ~8th significant digit up) even with the **same** flag value: ONNX embedder inference plus
    HNSW's approximate construction jitter across restarts. It was proven independent of this
    feature by running `--entity-graph true` against itself twice. What holds across restarts is the
    top-k **candidate set**, so the script asserts that (order-independent) — a real defect (the flag
    leaking into ranking, the wrong table, empty or garbage results) still fails it. The literal
    byte-identity proof lives in-process, in `the_reader_does_not_change_ranking`.
It must exit non-zero if any step fails, must never write to the production store
(`/home/*/.local/share/amem`), and must kill the service it started. The script is checked in
(`specs/checks/`) so a reviewer can re-run the proof.

**R4 — nothing else reads it.**
`retrieve_semantic`, `search_with_type`, `retrieve_related`, the MCP tools, the lexical concept graph
and `consolidate` are unchanged. The lane participates in **no** ranking path; the new route returns
context and nothing else.

### Non-Functional

- **N1** — the default build is unaffected: `cargo build`/`cargo test --workspace` with no features
  behave exactly as before, no new dependency, no new default-on behaviour.
- **N2** — the quality gate stays green and is not weakened: `cargo xtask lint` = 0 findings,
  `cargo xtask fmt` = 0 hunks, and the workspace test count may only go **up** (425 → 425+).
- **N3** — the reader stays a deterministic pure function: the same store + query + config yields the
  same rendered context.
- **N4** — English only, in code, comments, docs and output.
- **N5** — no test may be deleted, weakened, or made conditional to obtain a green gate; no
  `#[allow(...)]` may be added to silence a lint.

---

## Architecture

```mermaid
flowchart TD
    C["extraction cache (JSONL)"] --> L["amem entity-graph load  (subcommand)"]
    L --> T["redb ENTITY / RELATION / ENTITY_BY_ITEM / RELATION_BY_ENTITY"]
    Q["query string"] --> R["entity_reader::context_for_query (pure)"]
    T --> R
    R --> G["GraphContext: entities + relations + unmatched_terms"]
    G --> RT["GET /v1/memory/:topic/graph-context"]
    F["AGENT_MEMORY_ENTITY_GRAPH (default false)"] -.gate.-> RT
    RT --> A["caller: context to accompany retrieval"]
    BM["BM25 / vector ranking"] --> SR["search results"]
    G -.->|"never participates in ranking"| SR
    X["xtask test"] --> W1["cargo test --workspace"]
    X --> W2["cargo test --workspace --all-features"]
```

**Key decision — a flag plus a separate route, not a fused lane.** The lexical co-occurrence lane
failed its harm gate because it *appended expansion terms to the BM25 query* (gained 29, lost 286 —
a ratio of 0.10 against a bar of ≥ 2). This reader never touches the query; it returns separate
context. A dedicated endpoint makes that structural rather than a property of the current
implementation, and keeps the default path bit-identical whether the flag is on or off. The rejected
alternative — a third RRF lane — is exactly the shape that already failed.

**Key decision — `amem entity-graph load` is a subcommand.** Measured rule (C85): there is no repo
checkout on the production host; scheduled/ops actions must be subcommands of the already-deployed
binary, because repo scripts drift invisibly (C84: a deployed Python reporter was 8 hours stale and
published a label the register had already retracted).

**Key decision — `cargo xtask test` runs the suite twice.** The default run is the cheap proof that
nothing else regressed; the `--all-features` run is the only one that compiles the lane's tests
(measured: `--features entity-graph` alone does not even compile). One invocation cannot be both, and
a gate that silently skips the lane is the defect this requirement exists to remove.

**What this spec is not**: not the completion of corpus extraction, not the G5 judged run (both are
orchestrator-run measurements), not production enablement, not a change to the extraction prompt, the
reader's matching rules, `extract_concepts`, `concept_sequence`, the stoplist, or the lexical graph.

---

## TDD Contract

The acceptance test is **T1.2** — the one a plausible implementation satisfies in appearance only.

| # | Test | Given | Expects | Catches |
|---|---|---|---|---|
| T1.1 | `xtask_usage_and_tasks_agree_on_test` | the new task registered | `cargo xtask usage-check` exits 0 | a task added to `TASKS` but not `USAGE` (or the reverse) — the discoverability guard |
| **T1.2** | **`the_test_task_fails_when_no_test_ran`** | **`cargo xtask test` restricted to a filter that matches nothing** | **non-zero exit + a message saying the lane's tests did not run** | **the naive implementation: report green because every invocation returned 0 (an empty selection returns 0)** |
| T1.3 | `the_test_task_runs_the_lane_tests` | a green tree | exit 0, and the output contains ≥ 12 `entity_reader::tests::` lines | a task that runs only the default suite (0 reader tests) |
| T1.4 | `the_test_task_fails_closed_without_cargo` | `PATH` without `cargo` | non-zero exit + a clear message | a gate that reads as a pass when it cannot start (C66 rule) |
| T2.1 | `the_harness_prints_the_clean_population` | the 40 frozen questions, `--dry` | the four counts and `CLEAN (retrieved AND covered)` are printed; **zero** judge calls (no API key set) | a harness that reports only the retrieval rate |
| T2.2 | `the_confounded_number_is_never_a_verdict` | same run | the all-judged block is labelled confounded; the string `VERDICT` appears only in the CLEAN block | a harness that keeps one verdict over a mixed population |
| T3.1 | `graph_context_route_refuses_when_the_flag_is_off` | flag off, graph loaded | HTTP 404, body names `AGENT_MEMORY_ENTITY_GRAPH` | a route that silently returns an empty 200 (indistinguishable from "graph empty") |
| T3.2 | `graph_context_route_returns_context_when_enabled` | flag on, fixture graph seeded | 200; entity name + type + description present; ≥ 1 relation between two returned entities | a route wired to the wrong table, or one that returns raw rows without descriptions |
| **T3.3** | **`graph_context_route_reports_an_empty_graph_rather_than_fabricating`** | **flag on, no entities in the store** | **200 with `"graph":"empty"` and zero entities** | **the over-application bug: returning unrelated context whenever the query matches nothing** |
| T3.4 | `entity_graph_load_is_idempotent_and_readable` | the same cache loaded twice | `amem entity-graph status` counts identical after both loads, and equal to the read-back from the tables | a loader that appends instead of replacing |
| **T5.1** | **`status_reports_coverage_not_just_counts`** | **a store whose graph covers part of the corpus, and one whose graph is empty** | **coverage printed as `covered/items (pct)` from the store; the empty-graph case prints `0/<items> (0.0%)` rather than omitting the line** | **the naive status: entity counts only, so "the graph is loaded" and "the graph is loaded for 76% of the corpus" look identical** |
| T6.1 | `the_end_to_end_proof_passes` | `bash specs/checks/12-e2e-graph-rag.sh <copy>` | exit 0; flag-on body contains ≥ 1 entity with a description and ≥ 1 relation; flag-off body is a 404; the two search bodies are identical | a surface that is wired but cannot actually be exercised against a served store |
| **T4.1** | **`the_reader_does_not_change_ranking`** | **a fixture query, flag on and flag off** | **`search_with_type` / `retrieve_semantic` return identical ordered keys and scores in both runs** | **the over-application bug on the other side: the new surface quietly entering the ranking path** |

---

## Exit Criteria

Each line's first backticked span is the command. All were run against the pre-implementation tree
and observed to FAIL (or, where they can only pass post-implementation, that is stated).

- [ ] `cargo xtask usage-check` — exits 0 (fails pre-implementation: `test` is not yet a task)
- [ ] `cargo xtask test` — exits 0 on a green tree, and its output contains `entity_reader::tests::`
- [ ] `cargo xtask test -- --test __no_such_test__` — exits **non-zero** (the anti-vacuity guard)
- [ ] `cargo xtask ci` — every stage it **reaches** reports `verdict OK`, and the run is blocked by
      `dead-code` with **exactly** the two pre-existing `uncalled_public_fn` findings named below
      *(amended 2026-09-26, twice, both times from measurement: (1) the original form demanded
      `rc=0` from `ci`. On the untouched tree `cargo xtask dead-code` fails with exactly two PROVEN
      findings — `identity_pretty` (`crates/server/src/identity.rs`, listed in
      `deploy/reachability-baseline.json`) and `default_backfill_out`
      (`crates/server/src/metrics_backfill.rs`), both documented NEVER_CALLED in
      `docs/04-codebase-audit.md` — so that is the tree's own condition, not this spec's to change,
      and an earlier pass tried to satisfy it by deleting the two functions, which is out of scope.
      (2) MEASURED: `ci` SHORT-CIRCUITS at the first blocked stage — with `dead-code` blocked, the
      test stage never runs inside `ci` (`RUN OUTCOME: task=ci verdict=BLOCKED (dead-code)`, zero
      occurrences of the test summary). The lane's test gate is therefore `cargo xtask test`, which
      the criterion above asserts directly.)*
- [ ] `cargo xtask lint` — exits 0 (`verdict OK findings=0`)
- [ ] `cargo xtask fmt` — exits 0 (`verdict OK`)
- [ ] `cargo test --workspace` — exits 0, and its pass count is `>= 425`
- [ ] `uv run specs/checks/12-entity-graph-gate.py` — runs the whole battery above **plus** the three
      surface tests and the ranking-unchanged control, and exits 0 only if every check passes
      (fails pre-implementation: the task, the route and the subcommand do not exist)
- [ ] `cargo build --release --features entity-graph,llm -p agent-memory-server` then
      `./target/release/amem entity-graph status --data-dir /projects/_tmp/c48-corpus` — prints
      entities, relations **and coverage** `covered/items (pct)` with a non-zero `items` count
      (fails pre-implementation: no such subcommand)
- [ ] `bash specs/checks/12-e2e-graph-rag.sh /projects/_tmp/c48-corpus` — the end-to-end proof:
      load, serve, real HTTP context with the flag on, 404 with it off, byte-identical search in both
      runs, exit 0 (fails pre-implementation: the script does not exist)
- [ ] `git diff -U0 HEAD -- crates/core/src/memory.rs | grep -E "^[+-]" | grep -E "fn (retrieve_semantic|search_with_type|retrieve_related)"` — prints nothing: the ranking
      entry points are untouched. *(Amended 2026-09-26 after the first implementation pass: the
      original criterion forbade the file from appearing in the diff at all, but the route needs a
      `MemoryService::entity_graph_context` method, and that method is additive, feature-gated and
      outside ranking. The criterion is now the behaviour it was a proxy for — the ranking functions
      themselves — plus T4.1 below.)*
- [ ] `cargo test -p agent-memory-server --test integration_entity_graph_surface --features entity-graph,llm` — exits 0, runs a non-zero number of tests, and includes the
      ranking-identity control (identical search results with the flag on and off)
- [ ] `[ "$(sha256sum specs/12-entity-graph-gate-and-surface.md | cut -d' ' -f1)" = "$(cat specs/checks/12-spec.sha256)" ]` — the spec
      contract itself is unedited *(amended: the earlier `git status -- specs/` form flagged the
      spec's own creation, since a new file is untracked by definition; the expected hash lives in
      `specs/checks/12-spec.sha256` so there is one source of truth)*

## Guardrails

- Do **NOT** edit `specs/` — the spec is the contract. Report a wrong premise instead of coding
  around it.
- Do **NOT** commit, `git add`, `git push` or `git checkout`. Leave every change in the working tree;
  the orchestrator reviews the diff, runs the criteria and commits.
- Do **NOT** weaken, delete, or conditionally skip a test to obtain a green gate; do **NOT** add
  `#[allow(...)]` to silence a lint (repo standing rule, `CLAUDE.md`): fix at the site.
- Do **NOT** touch `extract_concepts`, `concept_sequence`, `window_pairs`, the stoplist, the
  extraction prompts, or the lexical concept graph — the extractor also drives consolidation's
  Jaccard similarity.
- Do **NOT** change `retrieve_semantic`, `search_with_type`, `retrieve_related`, the MCP tools, or
  anything in `consolidate.rs`.
- Do **NOT** change `deploy/` or enable the lane in any unit file. `default_value_t = false` with no
  enablement story in this spec is intentional: production enablement follows a G5 measurement, and
  that decision is the human's.
- Do **NOT** run background processes, `/loop`, Monitor, pidag, or any delegation (no `pi-delegate`,
  no sub-agent): work in foreground `Read`/`Edit`/`Write`/`Bash` calls.
- Do **NOT** call any ollama-cloud endpoint from an acceptance step — it is at 100% of its weekly
  quota and answers HTTP 429. Any measurement that needs an LLM is the orchestrator's, not yours.
- Report **raw output**, never a summary of it, and never a number you did not see printed.
