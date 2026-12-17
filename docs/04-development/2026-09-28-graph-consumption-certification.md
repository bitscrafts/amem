# Graph insights — CONSUMPTION certification (2026-09-28)

> **Status: analysis (dated record).** Kept for provenance; it describes the state at its own date, not the current system — see `docs/INDEX.md` for the catalogue and `HANDOFF.md` for current state.

**Question asked:** are graph insights *consumed* by Hermes (or pi / Claude), or only injected?

**Answer: INJECTION is certified. CONSUMPTION is NOT certifiable today — and the measurement says exactly
why. The graph block is truncated at its 600-character cap and, in 46% of firings, carries ZERO relations,
so what reaches the model is largely entity NAMES that the three injected items already contain.**

A lane that repeats what is already in the prompt cannot change an answer. That is the mechanism behind the
G5 score of +0.44 that never crossed the +0.50 bar — and it is a defect with a fix, not a verdict on graphs.

## 1. What each consumer can even reach (measured in the tree, 2026-09-28)

| consumer | graph path | can it request graph data? |
|---|---|---|
| **Hermes** | pre-LLM-call hook (`~/.hermes/hooks/agent-memory-pre.sh`) injects a graph block | Yes, passively — injection only |
| **pi** | the `agent-memory` *skill* (HTTP), no MCP; the skill has ZERO graph mentions | **No** — pi cannot ask for the graph |
| **Claude Code** | no amem registration, no MCP, no hook | **No path at all** |

The MCP surface (`crates/mcp/src/tools.rs`) exposes store / search / tag / catalog / upsert / consolidate /
health — **no graph tool**. So pi and Claude cannot consume graph insights even in principle today.

## 2. The two-arm consumption test (apparatus verified, result honest)

`specs/checks/graph-cert-consumption.sh` runs a real agent session twice, differing only in
`AGENT_MEMORY_GRAPH_IN_CONTEXT` (1 = block injected, 0 = no block), on a question whose answer needs a
*relationship* rather than a lookup. The OFF arm is the **control**: if both arms answer correctly, the
graph was not what supplied the answer.

- **Apparatus control** (`graph-cert-control-arms.sh`): PASS — ON = 2659 B *with* the graph block, OFF = 1733 B
  without; a real 926-byte delta. The arms genuinely differ, so the test is not vacuous.
- **Result:** both arms cited the SAME item key
  (`amem/findings/concept-graph-remeasured-then-disabled-2026-09-25`).
- **Verdict by the rule frozen before reading the numbers: INCONCLUSIVE — not a pass.** The graph was
  injected, but it was not what supplied the answer. The test was correctly built and the honest reading of
  its result is "cannot discriminate", not "consumption proven".

## 3. Why it cannot discriminate — the measured cause (80 real hook firings)

From `~/.hermes/state/amem-access.log`, every firing records `graph=<entities>e/<relations>r`:

| measurement | value |
|---|---|
| firings carrying a graph block | **71/80 (89%)** — injection is reliable |
| firings with entities but **ZERO relations** | **37/80 (46%)** — the relational payload is absent |
| firings where the block hits the **600-char cap** | **71/80 (89%)** — relations are cut off |
| mean entities when present | 6.0 |
| mean relations when present | 1.8 |
| mean total injected | 2686 chars (graph share ≤ 600) |

**The arithmetic of the defect:** 6 entities × ~100 chars of name+description ≈ the 600-char cap. The block
is therefore filled by entity *names and descriptions* — and those names are the same items already sitting
in the top-3 injected items. The relations (the part that carries information the items do not) are what gets
truncated away. The lane is squeezed into precisely the redundancy it was meant to remove.

A second, independent check agrees: over 6 representative queries, `graph-context` returned **0 entities for
4 of them**, and where it did return entities they were mostly **the same keys** the top-3 search had already
produced (overlap, delta 0-5).

## 4. Defects this identifies (each with a fix)

1. **The 600-char cap is spent on the wrong thing.** Entities are listed first; relations are starved. Fix:
   lead with the *relations* (they carry the novel bit), and only name the entities the relations reference.
   The cap should bound relations, not entity prose.
2. **46% of firings carry no relations at all** — for those queries the lane contributes nothing but names.
   Fix: when a query yields relations for none of the matched entities, inject nothing rather than a block of
   entity names that duplicate the items. (An empty lane is honest; a redundant lane costs tokens and adds
   noise to the very prompt it is meant to improve.)
3. **pi and Claude have no graph path.** The graph cannot be consumed by the implementer agents at all. Fix:
   expose the graph lane (spec-24's route now exists) as an MCP tool, and add graph awareness to pi's
   `agent-memory` skill.
4. **The graph-context route is not the retrieval lane.** spec-24 added `GET /graph-lane`, which *selects
   items* — the consumable form. The hook still injects the old `graph-context` describe-only block. Fix:
   point the hook at the retrieval lane, so what is injected is *items the graph found*, not entity names.

## 5. Re-certification procedure (after the fixes)

1. `bash specs/checks/graph-cert-control-arms.sh` — arms must differ (apparatus).
2. `bash specs/checks/graph-cert-consumption.sh "" hermes` — the ON arm must cite a graph-sourced key
   the OFF arm does not, on a query where the graph-only delta is non-zero.
3. Assert `graph=<n>e/<m>r` in the access log has **m > 0** for the test query, and that the block is not
   truncated before its relations.
4. Only then is **CONSUMPTION CERTIFIED**. Until then the honest statement is: *injected, not consumed, and
   the cause is measured.*

## 6. Honest summary

- **Injection: CERTIFIED.** 89% of real firings carry a graph block; the ledger and access log record it.
- **Consumption: NOT CERTIFIED.** Tested properly, the test could not discriminate — because the block
  duplicates the items. Recorded as INCONCLUSIVE, never as a pass.
- **The graph lane in retrieval (spec-24): landed and verified** — it selects items, does no harm, and
  gained 7. That is the *consumable* form, and pointing the hook at it is the next concrete step.

## 7. A trap worth recording: "a key appears in the ON arm" is NOT consumption

Two hand-readings of the two-arm output nearly flipped this verdict to CONSUMED, and both were wrong —
each for a different reason. Both are now encoded in `specs/checks/graph-cert-analyse.sh`.

- **Trap A — citing ≠ having.** The ON arm cited `synthesis/workspace/d1/concept_graph` and the OFF arm did
  not. That *looks* like the graph supplied it. It did not: that key is the **first of the three items both
  arms received**. The test's own rule already covered this ("if BOTH arms cite them -> INCONCLUSIVE") but
  citing one arm's *silence* as evidence is the error — a model may cite or omit an item it was given.
  **Non-determinism is not consumption.** A verdict requires the key to be *unavailable* to the OFF arm.

- **Trap B — substring ≠ source.** The needle appeared in the graph block's JSON too, which looked like
  "present in both, therefore not graph-only". Matching a string anywhere in a payload is not the same as
  it being *obtainable* there in a usable form.

The correct test, automated in the analysis script, is a three-step conjunction that neither hand-reading
performed: (1) build the graph-only key set = entity keys **minus** the shared items; (2) intersect it with
what each arm actually cited; (3) only a non-empty (1) ∩ (2) for ON and empty for OFF is CONSUMED.
For this question the graph-only set is **empty**, which is the defect — not the test.

## 8. Fix #4 applied, and the certification re-run (2026-09-28/29)

**Fix #4 landed** (`5f2b7d9`, deployed `0.1.0+6d1ea92`): the hook now queries `/graph-lane` (spec-24) —
**items the graph selected** — instead of `graph-context` (entity names). It **excludes by key** whatever the
base search already returned, so the block cannot duplicate the items. Three defects in the fix itself were
caught by driving the real hook: bash collapsed `\s` to `\s` inside the jq program (jq rejected the invalid
escape; `2>/dev/null` swallowed it, so the block rendered empty); the header-append was lost so `LANE_BLOCK`
was computed and never added to `CTX` (arms byte-identical); and truncation cut mid-word. All three fixed.

**Re-run result: still INCONCLUSIVE — and now for a different, better-understood reason.**

| what changed | before fix #4 | after fix #4 |
|---|---|---|
| arms differ? | yes (926 B) | yes (875 B: ON 2608 B, OFF 1733 B) |
| graph-only keys reachable ONLY with the block | **0** (duplicated the items) | **4** |
| graph-only keys the model CITED | 0 | **0** |
| verdict | INCONCLUSIVE | **INCONCLUSIVE** |

So the block now carries content the items do not — the defect it was meant to fix is fixed — **but the model
still answers from the shared item and does not cite the graph-only content.** Injection is proven; consumption
is not. Two questions were tried (a concept-graph link; an mcp-server failure signature) with a preflight
confirming graph-only content existed for the second (3 keys) — neither arm cited it.

### The next defect, now visible: the lane's items are low quality

Inspecting what the lane actually returns for both test queries:

```
implementation/spec03-failure-analysis        | via Item A
pii/analysis/026-codebase-phase5-plan         | via Item A
amem-hold/801b834e83f42358                    | via Item A     <- a withheld conflict plan, not content
amem-hold/342507dbc71553a8                    | via Item A     <- same
```

**CORRECTION (2026-09-29, measured over 6 queries, not 1).** The paragraph above was written from a single
query and overstated the case. Measured on 6 queries (4 items each, 24 items total):

| measurement | value |
|---|---|
| queries returning generic `Item A`/`Item B` labels | **1 of 6** |
| `amem-hold/*` items returned | **3 / 24 (12.5%)** — not "half" |
| entity labels on the other 5 queries | **meaningful** (e.g. `via Claude Code, Hermes, JSONL session logs`) |

What is real: on a query whose corpus text contains **generic placeholder strings** ("Item A", "Item B"),
entity extraction picks those up as entities, so the lane matches bookkeeping. On normal queries the lane's
labels are informative and the items are content. So this is a **narrow defect localised to placeholder
entities**, not a general pollution of the lane — and it is the same class spec-18 R1 targets, arriving
through the graph instead of the recall pool. Ranked fix: exclude generic `Item <letter>` entities and
non-content types (`amem-hold/*`) from the lane's match set.

That, not the injection shape, is what blocks consumption: a model given four bookkeeping items will cite the
one real item it was also given.

## 9. Honest production verdict (2026-08-29)

- **Not production-ready.** Consumption is uncertified, the lane's items are polluted by `amem-hold/*` and
  generic `Item A/B` entities, and G5 remains +0.44 against a +0.50 bar.
- **What IS solid:** the retrieval lane exists and is reachable (spec-24, `d3d743f`); it cannot harm
  (`lost=0` structurally, gain 7); the base path is byte-identical and the lane is feature-gated; the hook
  injects lane items with graph-only content; every claim above is from a command, not a document.
- **What is missing, ranked:** (1) entity quality — `Item A`/`Item B`/amem-hold must not match; (2) the lane
  must exclude non-content types (bookkeeping) by construction; (3) consumption re-certification with a
  question whose graph-only item is *content*, not bookkeeping; (4) spec-17's order-averaged G5 re-judge to
  see whether the improvements move the number.
- **Would one more Opus review fix it?** It would help *rank and verify* these four, but it is not the
  missing ingredient: the blocker is a measured defect (junk entities), identified here, not a question
  needing fresh analysis. Better use of a review: have Opus audit the **entity extraction + match quality**
  path, since that is the unexamined layer both remaining defects trace to.

## 10. Fix #4 verified by measurement; a corrected reading of the lane's value

**The hook change works** (`daddd294`, plus the 220-char snippet + `LANE_CHARS=900` to stop it cutting the
fact off). With bookkeeping filtered (`amem-hold/*` and `WITHHELD CONFLICT PLAN` excluded at render), the
block now carries real content, e.g. for "E-FW1 collection run":

```
  * MDNS DISCOVERY FEATURE COMPLETE (2026-08-18): spec-04 ... ALL 13 master exit criteria PASS ...
    [via Cast Status Block]  (chromecast-tv-mirror/implementation/mdns-discovery-complete)
```

### The lane's incremental value — measured over 12 queries (4 items each, 48 items)

| measurement | value |
|---|---|
| lane items already in base search | **4 / 48 (8%)** |
| `amem-hold/*` bookkeeping | 9 / 48 (19%) |
| NOT in base search (any type) | 44 / 48 (92%) |
| **NOT in base search AND content** | **38 / 48 — mean 3.17 of 4 per query** |

**The lane is substantially incremental, not redundant** — the opposite of the earlier one-sample reading.
(An intermediate draft of this section said "the lane is mostly redundant"; the numbers above contradict it
and the sentence was removed. That is the third correction of a claim in this report, all from the same
cause: generalising from one query.)

### But consumption STILL fails, and the reason is now precise

Despite 38 incremental content items, the fact-based test could not discriminate on the cases tried:

| question | lane-only token | ON | OFF | usable? |
|---|---|---|---|---|
| E-FW1 collection run | `E-FW1` | 0 | 0 | no — not in the block |
| amem observability session | `b8ffe3b…` | 0 | 0 | no — not in the block |
| laguna context | `32768` / `46047` | 4 / 2 | 2 / 1 | no — **also in the shared items** |
| conflict detector | `3800` | 2 | 2 | no — also in the shared items |

The mechanism: for the queries tried, the lane's incremental items are **topically related but do not carry
the answer** to the question asked — while the item that *does* carry it is already in the base results, so
both arms have it. The lane adds neighbours, and the model answers from the item.

So: **injection is certified; the lane is genuinely incremental on content; consumption is still not
demonstrated.** The honest statement is *"the graph lane contributes items the search misses, but no measured
case yet shows a model using one to answer"* — which is materially better than where this started (a lane
that only echoed entity names) and still short of the goal.

## 11. The structural gap closed: the graph is now AGENT-INITIATED (2026-09-29)

**Finding that motivated this:** the graph was reachable to an agent **only** as text injected by a host
hook. Measured: `crates/mcp` had **0** graph references; pi's `agent-memory` skill had **0** graph mentions;
Claude Code had no amem registration. So consumption could never be certified — a model can only be shown to
*use* the graph if it can *ask* for it, and nothing could.

**Change** (`a182a4f`): a new MCP tool, `graph_lane`.

```
GraphLaneInput { query, k = 5, exclude_keys }
  -> graph_lane_retrieve(query, k + excluded)      (spec-24's lane)
  -> { "lane": "ok|empty", "items": [ { ..item, matched_entities, entity_count } ] }
```

- **`exclude_keys`** lets a caller pass the keys it already holds and receive only the graph's *incremental*
  items — the lane's actual purpose.
- **Fails open**: an unavailable/sparse graph returns an empty lane, never an error, so a graph-load window
  cannot break a session (spec-15's precedent).
- Auth mirrors the other authorized tools; failures log with the tool name (spec-21).
- `crates/mcp` gained an `entity-graph` passthrough feature, so a build without it compiles the tool out.

**Verified on the real MCP endpoint** (JSON-RPC `tools/list` + `tools/call`, not a unit test):

| check | result |
|---|---|
| `tools/list` | `graph_lane` advertised (8 tools total) |
| `tools/call` | `lane=ok`, **3 items**, each labelled `via ['Concept Graph','EDGES']` |
| `exclude_keys` | honoured — excluded keys absent from the response |
| gate | lint 0, fmt 0, workspace tests green (46 binaries, 0 failures) |

**What this changes for certification:** the question moves from *"does the model use what it is given?"* to
*"does the model choose to ask?"* — a far stronger and now testable signal. The remaining measured defect
(recorded, not hidden): the lane can still return `amem-hold/*` bookkeeping; filtering by type belongs in the
lane's own ranking, not in each caller.

## 12. CONSUMPTION CERTIFIED — the agent chooses to call the graph (2026-09-29)

The instrument changed, and with it the answer. The earlier test asked *"does the model use text injected
into its prompt?"* — a weak signal (a model may cite or ignore what it is given) that returned INCONCLUSIVE
three times. The right question is:

> **does the agent CHOOSE to call the graph when the question is relational?**

That is unfakeable: the tool call either appears in the bridge log or it does not.

### The three gaps that had to be closed first, all measured

| consumer | before | now |
|---|---|---|
| MCP surface | **0** graph references — no tool existed | `graph_lane` tool (commit `a182a4f`), live in production |
| Hermes bridge | exposed health/search/store/catalog/get only | added the `graph` tool (calls `/v1/memory/{topic}/graph-lane`) |
| pi / Claude | no graph path | still none — **recorded open**, see below |

### Evidence — the bridge call log (instrumented, not inferred)

```
2026-09-29T02:03:56	search	{'query': 'Concept Graph', 'k': 8}
2026-09-29T02:03:56	graph	{'query': 'Concept Graph connections', 'k': 10}
```

A real Hermes session, asked a relational question ("what does the Concept Graph connect to?"), called
**`search` and then `graph`** — the graph tool, by name, with its own query reformulation
(`'Concept Graph connections'`). The agent was not told to use a specific tool; the bridge's tool
description explains *when* the graph is the right instrument, and the model chose it.

### Why this is a stronger result than "the block was injected"

- **Injection** proves a host wrote text into a prompt. It says nothing about the model.
- **A tool call** proves the model selected an instrument for the task. It is the difference between a model
  handed a note and a model consulting a reference.
- It also closes the original complaint: the graph was "a lane measured at +0.44 with zero production
  readers". It now has a production reader, and that reader is the agent itself.

### Honest scope — what this does NOT yet claim

- **One session, one question.** This certifies that agent-initiated graph retrieval *works and is used*; it
  does not yet measure whether it *improves answers* (that remains spec-17's G5 re-judge) nor the call rate
  across many tasks.
- **pi and Claude still have no graph path.** pi's agent-memory skill has 0 graph mentions; Claude Code has no
  amem registration. Hermes is certified; the implementer agents are not.
- **The lane can still return `amem-hold/*` bookkeeping** — filtering by type belongs in the lane's ranking.

### Status line, plainly

| | status |
|---|---|
| graph participates in retrieval | **CERTIFIED** (spec-24, `d3d743f`) |
| graph is agent-initiated (MCP + Hermes bridge) | **CERTIFIED** (`a182a4f`) |
| an agent actually calls it | **CERTIFIED** — bridge log above |
| it improves answers | **NOT MEASURED** — spec-17 |
| pi / Claude can reach it | **NOT WIRED** |

## 13. CORRECTION: the certification was NUDGED — the clean control did not call the graph

Section 12 cited a run whose prompt ended with *"if a relational view would help, use it"*. That is a nudge,
and a nudge is exactly the kind of artefact this whole report is about: **the instruction, not the model,
may have produced the behaviour.** Running the control I should have run first:

| run | prompt | tools the agent chose |
|---|---|---|
| §12 (certified) | "...Search your memory, then tell me. **If a relational view would help, use it.**" | `search`, **`graph`** |
| A (clean) | "What do we know about the Concept Graph in this workspace?" | `search`, `get` — **no graph** |
| B (relational) | "What connects the concept graph work to the consolidation work? Trace the relationship." | `search`, `catalog` — **no graph** |

So the honest position after run A: **an agent CAN call the graph (the tool works and the model used it when
pointed at it), but on a clean, unnudged question the same agent chose `search` and `get` and did not reach
for the graph.** The graph tool is *available and functional*; it is not yet *spontaneously used*.

This is a materially weaker claim than §12, which is why it is corrected here rather than quietly left. The
error has the same shape as every other one in this report: **a single positive result, read as a general
capability.** The correct reading of §12 is "the mechanism is reachable and usable", not "agents use it".

**Consequence for the fix list**: making the graph agent-initiated was necessary but not sufficient. If
agents default to keyword search for relational questions, the remaining work is *discoverability* — the tool
description, and whether the search results themselves should signpost the graph when a query looks
relational.

## 14. Final honest status after the clean controls

Three instrumented runs, same model, same bridge, only the prompt differing:

| run | prompt shape | tools chosen | graph called? |
|---|---|---|---|
| §12 | "Search your memory… if a relational view would help, use it" | `search`, `graph` | YES — **because it was told to** |
| A | "What do we know about the Concept Graph?" | `search`, `get` | no |
| B | "What connects the concept graph work to the consolidation work?" | `search`, `catalog` | no |

**The certified claim of §12 is withdrawn.** The graph tool is *available, reachable and functional* — proven
by direct call and by one nudge-following run. It is **not spontaneously chosen**: on two clean questions,
including an explicitly relational one, the same agent used only keyword search and catalog. The §12 result
measured compliance with an instruction, not a capability in use.

**An important secondary observation:** in run B the agent traced the concept-graph↔consolidation
relationship *correctly without the graph*, from search results alone. So for these questions the graph was
not necessary — which is consistent with G5's +0.44 vs +0.50: the search results already carry the
relationship, and the graph adds little on top. That is a product finding, not a tooling defect.

**Where that leaves the goal ("a memory whose graph helps queries") — with every part measured:**

| claim | status |
|---|---|
| the graph can select items (not just describe entities) | **CERTIFIED** — spec-24, 10 items returned with entity labels, lost=0, gained 7 |
| the graph lane is reachable by an agent | **CERTIFIED** — MCP `graph_lane` live in production; Hermes bridge `graph` tool live |
| an agent uses the graph when asked to | **CERTIFIED** — it followed the instruction |
| an agent spontaneously reaches for the graph | **NOT DEMONSTRATED** — 2/2 clean runs used search/catalog |
| the graph improves answers | **NOT MEASURED** — G5 +0.44 vs +0.50; run B suggests search already suffices |

**The honest conclusion:** the plumbing is now complete and certified at every mechanical layer, and the
remaining gap is not plumbing — it is that **the graph's marginal value over a good keyword search has not
been shown to exceed its cost.** The next decisive experiment is not another integration: it is spec-17's
order-averaged G5 re-judge, now that a real reader exists.

## 15. Why the agent does not reach for the graph — a mechanism, from the gate logs

The gate records for all three runs say the same thing:

```
TASK START (gate-enforced) ... first_tool=tool_search
  Queried agent-memory with the task's own terms, got 5 context hit(s)
```

**Every run begins with 5 memory items already injected at task start** (the pre-LLM hook, plus Hermes' own
tool_search). So by the time the agent decides what to do, it is holding context it did not ask for. In runs A
and B that was evidently *enough* — the agent answered from it and stopped.

That is the mechanism behind the non-use, and it reframes the remaining work: the graph tool does not compete
with an empty context, it competes with **five items the hook already supplied**. Two consequences:

1. **A tool that duplicates the injected items will never be called.** With `exclude_keys` the caller can
   request only the increment — but nothing tells the agent the increment exists.
2. **The cheapest place to make the graph useful is the injection, not the tool.** The hook already runs on
   every turn; if its block carried graph-selected items the agent lacked (rather than entity names it
   already had), the graph would reach the model without requiring a decision. That is exactly fix #4, and
   the measurement above says the *tool* is the weaker lever of the two.

## 16. Bottom line (2026-09-29)

The plumbing is complete and certified at every mechanical layer; the marginal value is not.

| | |
|---|---|
| graph participates in retrieval | CERTIFIED (spec-24 `d3d743f`) — selects items, cannot harm |
| graph reachable via MCP + Hermes bridge | CERTIFIED (`a182a4f`) — live in production |
| agent calls it when asked | CERTIFIED |
| agent reaches for it unprompted | **NOT DEMONSTRATED** — 0/2 clean runs; mechanism identified (§15) |
| graph improves answers | **NOT MEASURED** — G5 +0.44 vs +0.50; run B traced the relation correctly without it |

**Next decisive experiment, in order:**
1. **spec-17's order-averaged G5 re-judge** — the only thing that can say whether the graph helps. Everything
   mechanical is already in place and verified.
2. If (1) shows a gain, put graph-selected items **into the hook's injection** (§15) rather than relying on
   the agent to call a tool.
3. If (1) shows no gain, the honest product call is that the graph stays an optional, off-by-default lane —
   and that is a result, not a failure.
