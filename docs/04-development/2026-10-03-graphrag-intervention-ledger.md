# The GraphRAG intervention — 2026-09-29 → 2026-10-03

**Status:** closing. This is the single document for the arc whose goal is *"a fully functional
memory whose graph helps the queries"* — not a graph that is merely stored, described, or
available. It records what was proved, what was measured and failed, what was broken on the way,
and exactly what remains.

**Why this document exists:** the arc's own history shows the failure mode it must avoid — a graph
that was reported as working while **no production code path read it at all** (§3, "zero
readers"). Every claim below is therefore tagged with how it is known, and anything unproved says
so.

---

## 1. The goal, in the user's words

> "we need a system fully working with a graph rag! thats the goal! every intervention we do is
> chasing this! we need a hermes and implementation agent memory! and it should use a graph to
> facilitate its work!"
>
> "understand that our goal is a fully functional memory with a graph helping with the queries!"

The distinction that drives everything below:

- **reachable** — the graph is wired to a route an agent *could* call;
- **received** — graph content is injected into the model's prompt;
- **used** — the model's answer changes because of it;
- **helps** — the answer is *better* because of it.

This arc moved the graph from **reachable-by-nobody** to **used**, and produced the first
confound-free measurement of whether it **helps** (§6).

---

## 2. Status: what is proved, and what is not

| Claim | State | Evidence |
|---|---|---|
| The graph participates in **retrieval** (selects items) | **PROVED** | spec-24 `d3d743f`; `GET /v1/memory/{topic}/graph-lane`; 10 items returned with entity labels |
| That lane **cannot harm** base results | **PROVED (structural)** | union appends *after* base positions, so `lost=0` by construction — not by luck; the gate refuses a vacuous pass (`gained==0`) |
| The agent can **ask** for the graph | **PROVED, deployed** | MCP tool `graph_lane` in production's `tools/list` (`0.1.0+a182a4f`); Hermes bridge tool `graph`; 2 agent-initiated calls logged |
| Graph content is **injected** into Hermes prompts | **PROVED** | control arms differ by ~1.6 KB; ledger `graph=Ns/Mr` per firing |
| The agent reaches for it **spontaneously** | **NOT DEMONSTRATED** | 0 calls in 2 clean runs, incl. an explicitly relational question; mechanism: 5 items are pre-injected, so a tool duplicating the prompt is never called |
| The graph **improves answers** | **MEASURED, FAILS THE BAR** | order-averaged G5 **+0.375** (clean n=36) vs a **+0.50** bar — §6 |
| The graph's **relations reach the model** | **PROVED after a repair** | C139 — 43% of firings before, **0 of 407** after, restored and verified at `graph=7e/10r` — §5 |
| `pi` / `Claude Code` can reach the graph | **NOT WIRED** | pi's `agent-memory` skill has **0** graph mentions; Claude Code has no amem registration |
| Communities / hierarchical summaries | **ABSENT** | zero community references in the tree — spec-25 |
| Multi-hop traversal | **BUILT, UNMEASURED** | spec-26: implementation complete and verified; the 3-arm judging is incomplete — §7 |

Production: **`0.1.0+a182a4f`**, `git_dirty=false`, built 2026-09-29T01:55:06Z.

---

## 3. The finding that started the arc: the graph had zero readers

Every one of the following was true at once, which is why the graph could be "done" for two weeks
without helping anything:

- `ConceptGraph::expand_query` existed, was unit-tested, and **no production code called it**.
- `graph_lane.rs` existed and called `expand_query`, but was referenced **only by its own tests** —
  not by search, not by any route.
- The single graph reader was `graph_context`: **injection only**, structurally outside ranking.
- Each entity already carried `e.items` (the item keys it came from) — consumed **only to count
  coverage** for `entity-graph status`.

So the graph could *describe* relations and could *inject* entity names, but could not **select an
item**. spec-24 added the missing edge (`entity -> items`) and the lane that walks it.

**The lesson, recorded because it generalised:** "the code exists and its tests pass" and "the
system uses it" are different claims. A component with no caller has no effect, however good it is.
This is the same defect shape as `remove_item` (below) and as the dead counters in C139.

---

## 4. What was built

| Commit | What |
|---|---|
| `5f2b7d9` | fix #4 — the hook injects the graph **lane** (items) instead of a describe-only entity block |
| `a182a4f` | MCP tool `graph_lane` + Hermes bridge tool `graph`; deployed |
| `79c9fca` | verifies `graph_lane` on the **deployed** surface |
| `d3d743f` | spec-24 — the graph participates in **retrieval** (`crates/core/src/graph_retrieval.rs`, `crates/server/src/routes/graph_lane.rs`) |
| `768166c`, `3be0a43` | the confound-free G5 instrument (`specs/checks/17-order-parity.py`) and its verdict |
| `65a110a` | production-readiness assessment + comparison to a generic GraphRAG |
| `9f6cf81` | specs 25/26/27 authored by Opus (communities, multi-hop, relations-as-targets) |
| `1ff4456`, `c57dbe6`, `0a4ee5d` | pre-dispatch gate corrections (criteria wrongly tagged `[guard]`) |
| `0d5b255` | **C139** — truthful counters + the relations fix #4 had dropped |

Key files: `crates/core/src/graph_retrieval.rs` (entity→items walk, union, rank, cap, label),
`crates/server/src/routes/graph_lane.rs`, `crates/core/src/entity_reader.rs`,
`crates/mcp/src/tools.rs` (`graph_lane`), `deploy/hermes/agent-memory-pre.sh` (the hook).

---

## 5. C139 — the defect worth remembering, because we caused it

**Recorded as C139 in `docs/01-overview/OPEN-REGISTER.md`; now closed.**

Fix #4 was written to make the hook inject *items the graph selected* rather than entity names the
prompt already contained. It worked, and in doing so it silently **removed the relational half of
the graph from every firing**, because the route it switched to returns `{query, lane, items}` and
**that payload carries no relations at all**.

Measured from the live access log — before versus after the change:

```
BEFORE fix #4:  35 of 81 firings carried >=1 relation   (43%)
AFTER  fix #4:   1 of 407                               ( 0%)
```

Two separate defects, one release:

1. **Dead counters.** The lane path never assigned `N_ENTS`/`N_RELS`, so the log read `graph=0e/0r`
   while `graph_chars>0` — self-contradictory, and it made the relation-share measurement (the
   46%-zero-relations finding, and spec-27's whole target) read 0 permanently. Entities are now
   counted on the lane path as distinct `matched_entities`; relations from the context body.
2. **Relations dropped.** They are the one thing the graph has that keyword search cannot supply,
   so they are now fetched **always**, with the cap sizing the items part *around* them — truncation
   eats items, never relations.

**A third defect, caught by a guard rather than by us:** the first attempt at the fix made an
**entity-only** graph inject *nothing*. `specs/checks/15-hook-injection-shape.sh` failed and caught
it. That guard exists precisely for this, and it earned its place.

Verified after the fix:

```
spec-15 hook shape guard ..... ALL CASES PASS
spec-22 skip-rules guard ..... ALL CASES PASS
apparatus control ............ arms differ (ON 3232 B with the block, OFF 1571 B without)
live ......................... graph=5e/3r and 3 relation lines delivered in the text
honest counting .............. graph=3e/0r for a query that genuinely has no relations
```

**The generalisable lesson (in `DO-NOT-REPEAT.md`):** a change that improves one property of a
pipeline can silently remove another, because **a route's payload is exactly what it carries** —
not what its name suggests. Switching a consumer to a better-sounding endpoint is a data-contract
change and must be diffed field by field. Nothing failed; nothing warned; the relations were simply
gone, and only a *counter* would have shown it — and the change had broken the counter too.

---

## 6. Does the graph help? The measurement

**The bar is frozen at +0.50** (0–10 scale) and was fixed before the measurement, by the review
report. The instrument is `specs/checks/17-order-parity.py`: it judges every question **in both
slot orders** and averages, because the original measurement had a **slot-order confound** — the
same answer scored 7.650 at position A and 8.325 at position B, a **+0.675** advantage purely from
where it sat. That confound was larger than the effect being measured, which is why the on-record
figure could not be trusted.

| Population | base | graph | **gain** | W/L/T | slot bias | verdict |
|---|---|---|---|---|---|---|
| ALL (n=40) | 7.825 | 8.175 | **+0.350** | 13/4/23 | +0.025 | FAIL |
| CLEAN (n=36) | 8.153 | 8.528 | **+0.375** | 11/3/22 | −0.014 | **FAIL** |
| on record, single-order (biased) | 8.25 | 8.69 | +0.44 | — | not cancelled | FAIL |

The confounded measurement **understated** the graph (+0.175 raw vs +0.350 true), because slot B is
the better-scoring slot and the graph material happened to be graded there less often.

**How to read +0.375 honestly.** It is *below the bar we set*, so the lane does not ship as a
**ranking** lane. It is also **consistent with the published field**: an entity graph scoring 0.417
against flat vector 0.468 (Selective Forgetting, arXiv:2608.28978), and GraphRAG "frequently
underperforming vanilla RAG" with a +4.5% reasoning-depth gain at 2.3× latency (GraphRAG-Bench,
arXiv:2506.05690). Our corpus is factual lookup — the regime where graphs are known not to help
much. So this is not evidence of a botched implementation; it is evidence that **this graph, on
this corpus, is not a ranking improvement.** Both statements are true and the first does not excuse
the second.

**Where the graph *does* earn its place (no bar applies):** as an **injection source**. The lane
delivers items base search does not return — measured over 12 queries × 4 items = 48 lane items:
**44 (92%) are not in base search at all**, **38 (79%) are not in base search and carry content**,
overlap is 4 (8%), and the mean is **3.17 of 4 items per query** that are incremental. Injection is
safe (the union cannot displace base results), fast, and feature-gated. This is the path where the
graph can help **without** clearing a ranking bar, and it needs no algorithm — only pointing the
injection at the lane (which fix #4 did, and C139 repaired).

**Entity quality is not the problem.** Over 10 queries / 78 slots: 5 generic (6%), 75 distinct
names. Types: CONCEPT 25, PROJECT 19, FILE 14, TOOL 13, TECHNOLOGY 5, ORGANIZATION 1, METRIC 1. An
earlier claim that "junk entities dominate" was **withdrawn** — it came from one query. The gap is
**structural**, not garbage-in.

---

## 7. What spec-26 measured, and what it did not

spec-26 (multi-hop traversal) **built and verified** its implementation: hop parameter threaded
through retrieval → route → MCP tool; 12 core + 4 server tests pass; base retrieval path untouched
(the G1 guard); harness dump `ALL CHECKS PASSED` over 4 arms × 40 questions; baseline reproduction
exact (+0.375 clean / +0.350 all).

The **hop cost profile** is measured (from `26h-arms-dump.sh`):

| arm | mean candidates | fanout capped | hub items skipped | latency |
|---|---|---|---|---|
| lane-h1 | 74 | 0 | 0 | 1305 ms |
| lane-h2 | 121 | 121 | 175 | 1304 ms |
| lane-h3 | 221 | 476 | 439 | 1309 ms |

Latency is **flat** (1304–1309 ms) — cost is candidate volume, not time. That is the useful,
already-earned result.

**The judging (the part that decides `DEFAULT_HOPS`) is INCOMPLETE.**

| arm | pairs | base | graph | gain | W/L/T | reads |
|---|---|---|---|---|---|---|
| lane-h1 (hops=1) | **40/40 COMPLETE** | 8.0875 | 8.1625 | **+0.0750** | 4W/6L/30T | FAIL vs +0.50 |
| lane-h2 (hops=2) | **40/40 COMPLETE** | 7.8875 | 7.9250 | **+0.0375** | 4W/**11L**/25T | FAIL vs +0.50 |
| lane-h3 (hops=3) | **40/40 COMPLETE** | 7.6125 | 7.8750 | **+0.2625** | 9W/**8L**/23T | FAIL vs +0.50 |

**The R12 rule decides on the CLEAN population** (questions where the graph could actually have helped —
`gold_rank.is_some() && graph_covered`), not the ALL population. That matters, and it reverses the naive
reading of the ALL gains:

```
arm        C_gain (CLEAN)   C_W/L/T     A_gain (ALL)   A_W/L/T
lane-h1       +0.125        4/5/27        +0.075        4/6/30
lane-h2       -0.167        3/9/24        +0.037        4/11/25    <- C_gain NEGATIVE
lane-h3       -0.056        6/8/22        +0.263        9/8/23     <- C_gain NEGATIVE
```

**THE MEASURED ANSWER: more hops makes it WORSE.** On the population the rule actually uses, only hops=1
has a positive gain (+0.125); hops=2 is **−0.167** and hops=3 is **−0.056** — both *below* hops=1, and
hops=2 is outright negative. Losses climb with hops on the ALL population too (6 → 11 → 8). Latency is flat
across arms (1340–1352 ms), so the cost of extra hops is candidate volume (74 → 121 → 221), not time.

**Note for honesty:** the ALL-population number for h3 (+0.263) is the largest of the three and would look
like "3 hops is best" if read alone. It is **not** what R12 uses, and the rule is frozen — it is not
re-tunable to the friendlier number (spec guardrail G8). Recording this because the two populations
disagree, and the disagreement is the kind of thing that gets quoted out of context.

**R12 RESULT: `DEFAULT_HOPS = 1`** (no hop count eligible), and that is **already the shipped constant**, so
**served behaviour is unchanged**. `26h-default-hops.py` exits 0 with `VERDICT: MATCH`.

**SPEC-26 STATUS: 23 criteria, 22 pass, 1 fails — and the failure is NOT this measurement.** Criteria #16–#23
all pass (arms dump, baseline reproduce +0.375/+0.350, all three lanes judged in both orders, the R12 rule,
and the baseline verdict+readings untouched). The single failure is criterion #1
`cargo test -p agent-memory-core --features entity-graph --lib multihop_`, and it is a **compile error, not a
test failure**:

```
error[E0432]: unresolved import `crate::consolidate::tag_conflict_pair`
    --> crates/core/src/consolidate.rs:2160:39
note: found an item that was configured out  (line 658: #[cfg(feature = "llm")])
```

A test module imports `tag_conflict_pair`, which is gated behind the `llm` feature, so under `entity-graph`
alone the lib **test target** cannot compile. **Verified pre-existing and not from spec-26:** `consolidate.rs`
is **clean in the tree** (`git status` empty for it) and was last touched in commit `9e4dc05` (2026-09-25) —
it is absent from spec-26's changed-path list. The multihop tests themselves pass under the compilable
feature set: `cargo test -p agent-memory-core --features entity-graph,llm --lib multihop_` → **12 passed, 0
failed**. Fix if the gate should be green: move that one import under the same `#[cfg(feature = "llm")]` (or
cfg-gate the test module) — one line, in a file outside spec-26's diff.

**This was completed by the scheduled cron job `333ebe91e2a9`** at 17:32Z on 2026-10-03 (fired 16:56Z, reset
+6 min), which finished lane-h3 20/80 → 80/80 and ran the R12 decision. Its two recorded incidents: the stored
OAuth token had expired (401, not a closed window — the script's PONG probe refreshed it), and lane-h2 was
re-passed rather than skipped because the arm runner has no full-arm short-circuit (harmless: readings stayed
80 and its verdict sha was byte-identical afterwards).

## 8. Honest limits of this document

- **+0.375 is not a defeat and not a pass.** It is below our own bar; it is in line with the
  literature; it does not establish that *no* graph helps, only that **this** graph as a **ranking**
  lane does not clear +0.50 on **this** corpus.
- **"Used" is proven for one path, at one moment** (an explicitly relational question during a
  deployed session). Spontaneous use was tested and **not** demonstrated.
- **The relation-share baseline of 46% is valid and predates C139** — it was taken 2026-09-28,
  before fix #4 broke the counter. It must be **re-taken** on the repaired hook before spec-27 is
  measured, because the instrument changed even though the metric did not.
- **spec-25's cost is unverified.** The ~261 LLM summary calls figure came from a Python emulation,
  not the Rust path. Measure before spending.
- Three claims made during the arc were **withdrawn after control runs** (graph use "certified",
  "junk entities dominate", "half the lane items are bookkeeping"). Each was one positive sample
  read as a general capability. The controls are what caught them, and the pattern is in
  `DO-NOT-REPEAT.md` §6.

---

## 9. What remains, and exactly how to resume

**Run the remaining spec-26 judging (after the 5-hour window resets):**
```bash
cd /projects/amem
for a in lane-h2 lane-h3; do bash specs/checks/g5-arm-run.sh $a; done
python3 specs/checks/26h-default-hops.py          # the DEFAULT_HOPS decision
bash /root/.hermes/skills/spec-author/scripts/spec-run.sh 26 verify
```
lane-h1 needs no re-run. `DEFAULT_HOPS` stays `1` throughout.

**Re-take the relation-share baseline on the repaired hook** (before spec-27 is measured):
```bash
grep -c 'graph=[0-9]*e/[1-9]' ~/.hermes/state/amem-access.log   # firings carrying >=1 relation
```

**Then, in order:** spec-27 (relations as retrieval targets — its measurement can now trust the log),
then spec-25 (communities; **measure its cost first**, literature says the win is modest), each
through `spec-run.sh` and `spec-split` where the planner said so.

**Still unwired, and the cheaper lever than any of the above:** `pi` has no graph path (0 mentions in
its `agent-memory` skill) and Claude Code has none at all. And per report §15, putting
graph-selected items into the **injection** — rather than chasing the ranking bar — is where this
graph can pay off with no new algorithm, which is exactly what fix #4 + C139 now do.

**Open items carried forward:** spec-17 residual (the +0.375 branch now means *fix*, not retire),
spec-18 R2 recall-pool scope (needs a human decision), the `{}}` options-override latent bug at
`amem-consolidate-cron.sh:50`, and the multi-hop judging above.


## 10. spec-27 — in progress, and one real defect found under load (2026-10-04)

**Part A is implemented and independently verified** (not the worker's word): `relmatch_` core tests 9/9,
the MCP relations-opt-in test 1/1, and the R6 harness `27r-hook-counters.sh` **ALL CASES PASSED** including
the control that matters — an entity-only payload logs `graph=2e/0r`, **not** `0e/0r`, so the dead-counter
defect C139 closed cannot come back. I reproduced the RED proof myself: with `relation_min_terms = 1` the
off-topic control FAILS (`9/10 off-topic queries match, allow <= 1`, rc=1); with `2` it passes (rc=0).

**The worker stopped on a STALE PREMISE and was right.** R6 was written when the counters were dead on the
lane path; **C139 (`0d5b255`) had already fixed them**, and post-dates the spec. Implementing R6 as written
would have set `N_RELS` from the lane's own `.relations`, which the hook never populates — re-creating the
exact defect, and double-rendering relations once the default flips. The spec was amended (R6 → harness +
proof; render order corrected to the verified behaviour: items first, relations after). Committed `ff534de`.

**Part B (the judge) is incomplete:** `lane-rel` reached 69/80 readings, no verdict, so
`27r-default-relations.py` exits 2 and **`DEFAULT_RELATION_TARGETS` stays `false`** (the spec's own safe
default — served behaviour unchanged).

### A REAL DEFECT, found under load — recorded because "flaky" is often an excuse
Verify's guard #13 (`cargo test --workspace --features …graph…`) went **FAIL** with
`test_search_survives_restart` panicking at `crates/core/tests/integration_persistence.rs:199` —
the assertion that **top-5 search results are identical across a restart**. That test guards the HNSW
index surviving a reopen; it is the thing that tells us search does not silently degrade to BM25-only.

Measured honestly rather than waved through:
- **full graph-feature suite, machine quiet: rc=0, 47 binaries, 0 failures.**
- the single test alone: **3/3 pass**.
- it failed **twice under CPU load** (during the arm dump, and during the verify while the judge was
  still running).

So it is **load-dependent**, not a regression — the worker's own diagnosis (the temporal-decay clock) fits.
**It is still a real defect**, because a guard that fails under load is a guard that will fail in CI and
be dismissed as flaky. It deserves its own spec; it does not block spec-27's Part B measurement.
