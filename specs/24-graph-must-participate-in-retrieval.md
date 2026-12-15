# amem — spec-24: the graph must participate in RETRIEVAL (GraphRAG), not only in injection
#: depends=- status=pending block=-

- **Project**: `/projects/amem`
- **Priority**: **the goal.** "A fully functional memory whose graph helps queries" is not achievable while the
  graph is structurally outside the query path. Today the graph *describes*; it does not *select*. This spec adds
  the missing edge: entity → items, and a retrieval lane that uses it, measured by a gate frozen in advance.
- **Status**: READY TO DISPATCH (authored 2026-09-28)
- **Source**: `docs/04-development/2026-09-27-amem-whole-codebase-review-and-improvement-report.md` §2.2 (Q2) and the
  measured forensics in register C112; plus `crates/core/src/entity_reader.rs`'s own module doc.
- **Depends-On**: spec-23 (the graph's noise must be reduced first, or the new lane will retrieve noise). Not a
  hard blocker — but landing 23 first makes this lane's measurement meaningful.

---

## THE GOAL THIS SERVES

**A Hermes- and implementer-facing memory that uses a graph to facilitate its work.** Concretely: when an agent asks
a relational question ("what did the change to X break?", "what connects X and Y?", "what do we know about Z?"),
the graph should *find the items that answer it* — not merely decorate the answer with entity names.

## Overview — what is missing, measured in the tree today

Three facts, each verified in `crates/` on 2026-09-28:

1. **The graph does not participate in retrieval.** `entity_graph_context` (`memory.rs:943`) returns entities and
   their descriptions. It does **not** return, or rank, a single item. The route's own module doc says it is
   *"STRUCTURALLY OUTSIDE RANKING … calls nothing that `search`/`retrieve_semantic`/`retrieve_related` also call"*
   (`crates/server/src/routes/graph_context.rs:1-14`).
2. **The concept graph's retrieval lane exists but has no production caller.**
   `ConceptGraph::expand_query` (`graph.rs:449`) is still reachable only through `retrieve_related`, and
   `graph_lane.rs` (which calls it at `:325`, `:535`) is referenced **only by its own test file**
   (`crates/core/tests/integration_graph_lane.rs`) — no route, no `memory.rs`, no `search.rs`.
3. **The edge GraphRAG needs already exists but is used only for counting.** Every entity carries `items` — the item
   keys it was extracted from (`redb_store.rs:1220-1233`: `items_with_entity` is "the union of every entity's
   `items` field"). That mapping is consumed **only** to produce a coverage number for `entity-graph status`.
   **Nothing walks it to retrieve.**

So the graph holds (a) entities, (b) typed relations, (c) a back-link to the items each entity came from — and the
query path uses none of it to *select* content.

### Why the lexical lane was removed from the query path — and why that is not a reason to stop

`entity_reader.rs:15-19` records it plainly: the old lexical co-occurrence lane *"appended expansion terms to the
BM25 query and failed its harm gate: 29 items gained, 286 lost (ratio 0.10, bar >= 2)"*. **That is a rejected
MECHANISM** — term-appending into BM25 — not a verdict on graph retrieval. This spec deliberately does **not**
re-attempt term-appending. It adds a **separate, union-style lane** that cannot harm the existing results, because
it adds candidates rather than perturbing the query the base retrieval already runs. That distinction is the whole
design, and the gate below exists to prove it.

---

## Verified Premises

- **CONFIRMED** `crates/server/src/routes/graph_context.rs:1-14` — the route is documented as structurally outside
  ranking and calls nothing the retrieval paths call.
- **CONFIRMED** `crates/core/src/graph.rs:449` `expand_query` exists; callers today: `graph_lane.rs:325,535` and
  `retrieve_related` (documented at `crates/server/src/config.rs:237` as the only caller).
- **CONFIRMED** `crates/core/src/graph_lane.rs` is referenced nowhere outside `crates/core/tests/integration_graph_lane.rs`.
- **CONFIRMED** `crates/core/src/store/redb_store.rs:1220-1233` — each entity carries `items` (the item keys it was
  extracted from) and that field feeds only `items_with_entity` for the status command.
- **CONFIRMED** `crates/core/src/entity_reader.rs:15-19` — the previously-removed lane's harm numbers (29 gained /
  286 lost, ratio 0.10, bar ≥ 2) and that its mechanism was appending terms to the BM25 query.
- **CONFIRMED (live)** the entity graph is populated in production and answers: `GET
  /v1/memory/workspace/graph-context?q=…` returns 200 with typed entities; coverage 1184/1211 (97.8%) at load.
- **UNVERIFIED (the implementer must measure first)** how many entities a representative query matches, and how
  many distinct items those entities' `items` lists union to — the population this lane would add. If the union is
  tiny or huge, the design below needs adjusting **before** implementation, and that is a finding to report.

---

## Requirements

### Functional

- **R1 (the edge is walked)**: given a query, the system resolves matching entities and returns the **item keys**
  those entities were extracted from — the union of their `items` lists, ranked by an explicit, documented rule
  (a natural choice: how many matched entities reference the item, then existing importance/recency). This is a new
  capability; it must not be simulated by re-running the text search and filtering afterwards.
- **R2 (a retrieval lane that ADDS, never perturbs)**: expose the result as a **separate** retrieval surface —
  a query parameter or a new route — so the base `search` results are **byte-identical** whether or not the graph
  lane is enabled. The base path must not be modified. *This is the requirement that distinguishes this design from
  the removed lane and it is the one most likely to be "simplified" away by an implementer — see the control.*
- **R3 (union, capped, and labelled)**: the lane returns at most `k` items, each labelled with the entity or
  entities that led to it (so a caller can see *why*), and never duplicates a key already in the base results when
  both are requested together.
- **R4 (the harm gate, frozen — the acceptance criterion)**: on a fixed corpus and question set, the graph lane must
  **gain more items than it loses**: `gained / lost >= 2` — the same bar the removed lane failed (ratio 0.10), so
  the comparison is apples to apples. Measured by leave-one-out on a **copy**: for each question whose gold item is
  known, does the lane's addition surface it (gain) or displace a previously-correct item (loss)?

### Non-Functional

- **N1**: the live store is **read-only**; all work on a copy. No re-extraction of the production graph.
- **N2**: no new runtime dependency; the lane must work with the existing extracted graph.
- **N3**: the base retrieval's latency and results are unchanged when the lane is not requested (R2 makes this
  testable; N3 is the *measured* version of it).
- **N4**: the graph lane must be **feature-gated** like the rest of the graph surface (`entity-graph`), so a build
  without the feature behaves exactly as today.

---

## Architecture

```
   query ──┬─────────────────────────────────────────────► BASE retrieval (BM25 + vector + RRF)
           │                                                    │  (UNCHANGED — byte-identical, R2)
           │                                                    ▼
           │                                              base results
           └──► entity match (existing reader)  ──► entities
                        │
                        ├── typed relations (existing) ──► context block (spec-23 filters this)
                        │
                        └── e.items  ◄── THE MISSING EDGE
                               │
                               ▼
                     union of item keys ──► rank + cap (k) ──► GRAPH LANE results
                                                                    │
                        explicit request? ──► merged (dedup) or returned separately (R3)
```

**Key decision — a UNION lane, not an expansion.** The graph's contribution is expressed as *additional candidate
items*, never as extra query terms. Expansion perturbs the ranking of everything (which is how the previous lane
lost 286 items); a union can only add, and if its candidates are bad the harm gate catches it without having
touched the base path. **Rejected:** (a) re-adding term expansion with better tuning — the mechanism is what failed;
(b) replacing the base ranking with a graph-ranked one — no measurement supports the graph as a re-ranker and it
would put the whole retrieval behind an unproven lane; (c) doing this only in `graph-context` — describing entities
is what we already have, and it is not retrieval.

**What this spec is not**: not a re-extraction, not the noise filters (spec-23), not the injection shape (spec-15),
not the recall-pool scope (spec-18), not the retention/reward work (F7).

---

## TDD Contract

| id | check | given | expects |
|----|-------|-------|---------|
| R1 | `specs/checks/24-entity-to-items.sh` | a copy with a known entity→items mapping | the lane returns exactly the union of those items' keys, ordered by the documented rule |
| R2 | `specs/checks/24-base-unchanged.sh` | the same query with the lane off and on | base results are **byte-identical**; the lane adds only what it labels |
| R2-CONTROL | same script, case 2 | a query matching NO entity | the lane returns nothing and base results are still byte-identical (an empty lane must not perturb) |
| R3 | `specs/checks/24-union-dedup.sh` | a query whose graph items overlap the base results | no key appears twice in the merged output; each has its entity label |
| R4 | `specs/checks/24-harm-gate.sh` | the fixed corpus + known-gold questions | prints `gained`, `lost`, `ratio`; exits non-zero if `ratio < 2` |

**R2 is the acceptance test.** The plausible-but-wrong implementation adds the graph's entities to the same query
the base search runs "so they reinforce" — which is exactly the removed mechanism, and it silently changes base
results. R2 asserts byte-identical base output, which that implementation cannot satisfy. **Falsify at the site the
check reaches:** temporarily have the lane append one term to the base query and confirm R2 FAILS.

---

## Exit Criteria

- [ ] `bash specs/checks/24-entity-to-items.sh` — the edge is walked correctly (R1)
- [ ] `bash specs/checks/24-base-unchanged.sh` — base byte-identical + empty-lane control (R2 + control)
- [ ] `bash specs/checks/24-union-dedup.sh` — union deduped and labelled (R3)
- [ ] `bash specs/checks/24-harm-gate.sh` — `ratio >= 2`, raw numbers printed (R4)
- [ ] `! git diff --name-only -- crates/core/src/search.rs crates/server/src/routes/search.rs` [guard] — the base retrieval path is untouched (R2/N3)
- [ ] `cargo xtask lint && cargo xtask fmt` [guard] — gate green
- [ ] `! grep -qE '/home/[a-z]+/\.local/share/amem' specs/checks/24-*.sh` [guard] — never the live store (N1)

**Prose criteria**:

1. Paste `gained`, `lost`, and `ratio` **raw**, plus the same numbers for the lane the report removed (0.10) so the
   comparison is explicit.
2. State the ranking rule for the union **and why**; if two rules were tried, give both numbers.
3. Report the measured base latency with and without the lane (N3), and the number of entities matched and items
   unioned for a representative query (the `UNVERIFIED` premise above).
4. If the lane fails the gate, say so plainly and **do not** ship it: the honest outcome is a measured negative,
   which is a result (it tells us the graph should stay in the injection role) — the failure mode is shipping an
   unmeasured lane.

---

## Guardrails

- **G1 — do NOT edit this spec.** If a premise is wrong, STOP and report which.
- **G2 — do NOT commit.** Leave work in the working tree.
- **G3 — do NOT write to the live store; do NOT re-extract the production graph** (N1).
- **G4 — do NOT modify the base retrieval path.** If the design seems to require it, STOP and report — that is the
  rejected mechanism (R2).
- **G5 — no hardcoded absolute paths** in committed files; run artifacts under `/projects/_tmp/`.
- **G6 — report raw output, never summed totals.**

### Error handling expectations

An entity match with an empty `items` list, an entity whose items no longer exist (archived or evicted), or a graph
that fails to load must each produce **no graph-lane results** and leave the base results untouched — never an error,
never a placeholder. A lane that errors when the graph is sparse would break every query during a load window; the
fail-open behaviour of the injection path (spec-15) is the precedent to follow.

---

## Files to Modify

| File | Change |
|------|--------|
| a new retrieval module (e.g. `crates/core/src/graph_retrieval.rs`) | R1/R3 — walk `e.items`, rank, cap |
| the retrieval surface (a route or a query parameter; the implementer proposes) | R2 — expose the lane without touching `search` |
| `specs/checks/24-*.sh` | new — the four checks |

**Not modified**: `crates/core/src/search.rs`, `crates/server/src/routes/search.rs`, the extraction pipeline, the
store schema.

---

## Appendix — the finding as filed

`crates/core/src/entity_reader.rs:15-19`, the recorded reason the previous lane is not in the query path:
*"The lexical co-occurrence lane appended expansion terms to the BM25 query and failed its harm gate: 29 items
gained, 286 lost (ratio 0.10, bar >= 2)."* And the report §2.2's winning classes, which this lane is built to
reach: *"relational and multi-hop ('what connects X and Y', 'what does X depend on or break'); entity-centric
orientation ('what do we know about <tool/project>)'."*

---

## REVIEW-EXTENSION — provenance, gate, and inherited rules

- **Owner of judgement**: the orchestrator. **Executor**: claude+sonnet.
- **Read first, in this order**: `entity_reader.rs` (its module doc is the design history), `graph_context.rs`,
  `redb_store.rs:1219-1243` (the `items` mapping), the report §2.2.
- **Labelling rule**: **CONFIRMED** = read/ran in this tree; **INFERRED** = reasoned. The population sizes are
  `UNVERIFIED` and must be measured before the mechanism is chosen.
- **Acceptance test + CONTROL**: R2's byte-identical assertion plus the empty-lane control.
- **Gate, frozen in advance** (the report's own bar — do not move it):

| what is measured | corpus | threshold | decided before the run? | if it FAILS |
|---|---|---|---|---|
| gained / lost from the graph lane | fixed corpus + known-gold questions | `>= 2` | **YES (2026-09-28)** | **do not ship the lane**; report it — a measured negative keeps the graph in the injection role |
| base results | same query, lane on/off | **byte-identical** | YES | the lane perturbed ranking — it is the rejected mechanism, stop |

- **Re-review**: resume the review session and map back to §2.2. If the lane ships, the graph's GAIN in spec-17's
  order-averaged re-judge is the number that finally answers "does the graph help?" — measured on the RETRIEVAL
  path, which is what the goal asks for.
