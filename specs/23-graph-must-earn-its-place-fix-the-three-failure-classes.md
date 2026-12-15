# amem — spec-23: the graph must earn its place — fix the three measured failure classes
#: depends=- status=pending block=-

- **Project**: `/projects/amem`
- **Priority**: **this is the spec that serves the goal.** Our memory is functional; the graph is the part that is
  not yet helping reliably. The report names three causes, each measured, each fixable. Fixing them is how the graph
  starts answering queries instead of being carried as an unproven lane.
- **Status**: READY TO DISPATCH (authored 2026-09-28)
- **Source**: `docs/04-development/2026-09-27-amem-whole-codebase-review-and-improvement-report.md` §2.2 (Q2 forensics) and §1.4/§1.8
- **Depends-On**: none technically. **Recommended order: after spec-17**, whose order-averaged re-judge tells you
  which class dominates — but every fix here is justified by the report's own measured evidence and can land
  independently.

---

## THE GOAL THIS SERVES (read first)

**A fully functional memory whose graph helps answer queries.** Today the graph is a pointer lane carried against a
FAIL, and its own injected header tells the model to treat it as suspect. That is not a graph helping — it is a
graph being apologised for. This spec removes the apology by fixing what the measurements actually showed.

## Overview — the three failure classes, each measured

The report's forensics (§2.2, `:478-490`) found that the graph's bad cases are **not** "the graph misleads the
model". They are three specific, mechanical defects:

1. **Instance collapse over repetitive event logs** — q37 (−6). The question was instance-specific ("which run?")
   and the graph block held **8 near-identical `deepseek-v4.1-flash → cli` relations drawn from different runs**.
   Entity extraction merges instances into one entity, so the relations **lose their instance identity** and the
   model cites the wrong run. *This is the real structural failure class.*
2. **Self-referential noise dominates the block** — q3 (−3). The gold was a withheld conflict plan; the graph block
   was dominated by `conflict plan → temporal/contextual/tag conflict` relations, i.e. **meta-noise about amem's own
   bookkeeping**, not knowledge.
3. **Budget share** — the graph is **~70% of the injected block** (§2.2 recommendation 1: cap at ≤25%). Every token
   it takes is a token the items lose, and the items are where the gold is 90% of the time.

Plus the evidence that the graph **does** help, which is the whole reason to fix rather than remove it: **G4 71.1%**
and **8W/2L** at its worst; q6 (+7), q28/q13 (+5) were won by the graph supplying **the specific relational fact**
(`worker -> pi: invokes with the wrong flag`) that a truncated or peripheral item lacked.

---

## Verified Premises

- **CONFIRMED** report `:484` — q37's graph block held **8 near-identical** relations from different runs;
  `:485` — q3's block was dominated by conflict-plan meta-relations.
- **CONFIRMED** report `:493` — "Cap the graph block at ≤25% of the injected budget. **Today it is about 70%.**"
- **CONFIRMED** report `:494-495` — the report's own proposed fixes: *"Drop relations whose source and target are
  the same pair repeated more than twice (the q37 pattern)"* and *"Exclude entities that come only from
  `workspace/activity*` and `amem-hold/*` items"*.
- **CONFIRMED (live)** `deploy/hermes/agent-memory-pre.sh` already clamps the graph to 25% of `MAX_CTX`
  (`_GRAPH_CAP=$(( MAX_CTX / 4 ))`, spec-15 R2) — so **R3 is partly landed**; verify it, do not re-implement it.
- **INFERRED** the graph block is assembled server-side at `/v1/memory/:topic/graph-context`
  (`crates/server/src/`, registered in `routes/mod.rs`) and rendered by the hook from its JSON. The implementer
  must confirm which side drops relations — the fix belongs where the pairs are still identifiable, i.e. where the
  relations are formed or served, not where lines are printed.
- **UNVERIFIED (must be measured by the implementer, do not assume)** the current pair-repetition distribution:
  how many (source,target) pairs appear more than twice in a live graph-context response, and what fraction of a
  block is `workspace/activity*`-derived.

---

## Requirements

### Functional

- **R1 (instance identity survives)** — a relation must not be emitted when the same (source, target) pair occurs
  more than **twice** in one response, as the report prescribes. Where the pair is genuinely repeated across
  distinct instances, the response must either (a) emit it **once with an instance qualifier** (run/turn/session
  identity where available), or (b) drop the duplicates. **Emitting 8 unqualified identical relations is the
  defect and must be impossible after this change.** The choice between (a) and (b) is the implementer's, justified
  by what identity information is actually available at that point.
- **R1-CONTROL** — a pair occurring **once or twice** must still be emitted, unqualified. A rule that drops all
  repeated pairs, or that adds a qualifier to single occurrences, fails the control.
- **R2 (bookkeeping-derived entities are excluded)** — entities that come **only** from `workspace/activity*` or
  `amem-hold/*` items must not appear in the graph block. "Only" is load-bearing: an entity also sourced from a
  knowledge item must stay. The report's own words: exclude entities that come *only* from those namespaces.
- **R2-CONTROL** — an entity sourced from a knowledge item **and** an activity item must still appear; a rule that
  excludes anything touched by activity fails.
- **R3 (budget share, verify not re-implement)** — the graph block is ≤25% of the injected context. Already
  implemented in the hook; the criterion proves it holds **with the new filtering in place**, and on a response
  where filtering removed nothing (so the cap is not merely a consequence of the filter).
- **R4 (no regression in what already works)** — the wins must survive: relational questions still get their
  specific relational fact. Concretely, the check re-runs the q6/q28/q13-shaped cases (a fact only the graph
  supplies) and asserts a relational line is still present.

### Non-Functional

- **N1**: the live store is read-only; all measurement on a copy (never `/home/*/.local/share/amem`).
- **N2**: no new runtime dependency.
- **N3**: the graph-context response must not become materially slower; report the measured before/after latency
  for one representative query.
- **N4**: the injection contract is unchanged — the block still carries its header, and the hook still fails open.

---

## Architecture

```
  items ──► entity/relation extraction ──► relations (source,target, provenance)
                                              │
                        ┌─────────────────────┴──────────────────────┐
                        │ R2: drop entities sourced ONLY from         │
                        │     workspace/activity* | amem-hold/*       │
                        ├────────────────────────────────────────────┤
                        │ R1: collapse (source,target) pairs          │
                        │     occurring > 2× (qualify or drop)        │
                        └─────────────────────┬──────────────────────┘
                                              ▼
                             graph-context response (JSON)
                                              │
                                    hook renders ≤25% of budget (R3, exists)
                                              ▼
                                    injected block (header + graph subset)
```

**Key decision — filter where the PROVENANCE is, not where the lines are printed.** Dropping duplicate lines in
the hook would work numerically but loses the reason: the hook cannot tell a legitimate repeat from an instance
collapse, and it cannot see which items sourced an entity. The fix belongs at the server/assembly side, where both
are still known. **Rejected:** (a) hiding the block behind a smaller cap (the cap already exists, and a smaller cap
hides the defect rather than fixing it); (b) disabling the lane (contradicts the goal); (c) post-processing in the
model prompt (the model cannot know either).

**What this spec is not**: not a re-extraction, not an embedding/ranking change, not the retention work (F7), and
not the recall-pool scope (spec-18). It changes **which relations and entities the block may contain**, nothing else.

---

## TDD Contract

| id | check | given | expects |
|----|-------|-------|---------|
| R1 | `specs/checks/23-graph-pair-collapse.sh` | a fixture whose relations include one pair 8× (the q37 shape), one pair 2×, one 1× | the emitted block contains the 8× pair **once** (or once-with-qualifier), and still contains the 2× and 1× pairs |
| R1-CONTROL | same script, case 2 | a fixture with only 1× and 2× pairs | all of them emitted, unqualified — the rule must not fire |
| R2 | `specs/checks/23-graph-exclude-bookkeeping.sh` | a fixture with an entity sourced ONLY from `workspace/activity*`, plus one also sourced from a knowledge item | the first is absent; the second is present |
| R2-CONTROL | same script, case 2 | a fixture where every entity is knowledge-sourced | nothing is dropped |
| R3 | `specs/checks/23-graph-budget-share.sh` | a response the filter did not change | graph chars ≤ 25% of `MAX_CTX` |
| R4 | `specs/checks/23-graph-wins-survive.sh` | a fixture reproducing q6's shape (a relational fact only the graph has) | a relational line naming both endpoints is present |

**R1 is the acceptance test.** The plausible-but-wrong implementation is "deduplicate the rendered lines" — the
block then contains the pair once but the model still cannot tell *which* run, which is the actual failure. R1's
fixture must therefore make the two mechanisms distinguishable: the check asserts either a single **qualified**
occurrence or a single occurrence **plus** the absence of the other instances, and the implementer must state which.
**Falsify at the site the check reaches:** revert the filter and confirm R1 FAILS on the 8× fixture.

---

## Exit Criteria

- [ ] `bash specs/checks/23-graph-pair-collapse.sh` — the 8× pair collapses; 1× and 2× survive (R1 + control)
- [ ] `bash specs/checks/23-graph-exclude-bookkeeping.sh` — only-sourced is dropped, shared-sourced kept (R2 + control)
- [ ] `bash specs/checks/23-graph-budget-share.sh` — ≤25% on an unchanged response (R3)
- [ ] `bash specs/checks/23-graph-wins-survive.sh` — a relational fact survives (R4)
- [ ] `bash specs/checks/15-hook-injection-shape.sh && bash specs/checks/22-hook-skip-rules.sh` [guard] — injection contract unchanged (N4)
- [ ] `cargo xtask lint && cargo xtask fmt` [guard] — gate green
- [ ] `! grep -qE '/home/[a-z]+/\.local/share/amem' specs/checks/23-*.sh` [guard] — checks never touch the live store (N1)

**Prose criteria**:

1. Paste the **before/after** graph-context response for one live-shaped query (on a copy), showing the repeated
   pairs before and their collapse after — the concrete evidence, not a count.
2. State which mechanism was chosen for R1 (qualify or drop) **and what identity information was available** to
   make the qualifier possible; if none was, say so and say what would be needed.
3. Report the measured latency before/after for that query (N3).
4. Report how many entities/relations the two filters removed on that query, raw.

---

## Guardrails

- **G1 — do NOT edit this spec.** If a premise is wrong, STOP and report which.
- **G2 — do NOT commit.** Leave work in the working tree (the orchestrator installs/deploys after review).
- **G3 — do NOT write to the live store**; do NOT re-extract the production graph (N1).
- **G4 — do NOT disable the lane, and do NOT remove the block's header.** The header carries the honest verdict and
  is required by the user's enablement decision (register C117).
- **G5 — no hardcoded absolute paths** in committed files; run artifacts under `/projects/_tmp/`.
- **G6 — report raw output, never summed totals.**

### Error handling expectations

A graph-context response that fails, times out or is empty must leave the items untouched and inject nothing extra
(the hook's existing fail-open). After filtering, a response that becomes **empty** must be handled as "no graph
context" (the block is simply omitted), never as an error and never as a placeholder line. The filter must not
convert a sparse-but-valid graph into a broken block.

---

## Files to Modify

| File | Change |
|------|--------|
| the graph-context assembly (server side; the implementer confirms the exact file) | R1 pair collapse, R2 provenance exclusion |
| `specs/checks/23-graph-pair-collapse.sh` | new — R1 + control |
| `specs/checks/23-graph-exclude-bookkeeping.sh` | new — R2 + control |
| `specs/checks/23-graph-budget-share.sh` | new — R3 |
| `specs/checks/23-graph-wins-survive.sh` | new — R4 |

**Not modified**: `deploy/hermes/agent-memory-pre.sh` (its cap already complies — verify, don't change), the
extraction pipeline, the store.

---

## Appendix — the finding as filed

§2.2, verbatim on the recommendation: *"keep it as an opt-in pointer, but shrink and gate it. Do not retire it:
G4 = 71.1% and 8W/2L say it holds something. Do not grow it either. 1. Cap the graph block at ≤25% of the injected
budget. Today it is about 70%. 2. Drop relations whose source and target are the same pair repeated more than
twice (the q37 pattern). 3. Exclude entities that come only from `workspace/activity*` and `amem-hold/*` items.
4. Measure the production shape before investing in freshness."*

And the winning classes to protect: *"relational and multi-hop ('what connects X and Y', 'what does X depend on or
break'); entity-centric orientation ('what do we know about <tool/project>'); and cases where items are truncated."*

---

## REVIEW-EXTENSION — provenance, gate, and inherited rules

- **Owner of judgement**: the orchestrator. **Executor**: claude+sonnet.
- **Read first, in this order**: report §2.2 (the forensics), then `deploy/hermes/agent-memory-pre.sh` (the cap and
  rendering), then the graph-context route and its assembly in `crates/server/src/`.
- **Labelling rule**: premises marked **CONFIRMED** (read/ran) or **INFERRED**; the two `UNVERIFIED` items above
  must be brought to CONFIRMED by measurement **before** choosing a mechanism.
- **Acceptance test + CONTROL**: R1's check plus its control; the control is what stops a filter that drops the
  graph's genuine wins.
- **Gate, frozen in advance**:

| what is measured | corpus | threshold | decided before the run? | if it FAILS |
|---|---|---|---|---|
| pairs occurring >2× in a graph block | the q37-shaped fixture | **0** | YES (2026-09-28) | the collapse is not applied |
| entities sourced only from activity/hold | fixture | **0** | YES (2026-09-28) | the exclusion is not applied |
| graph share of the injected budget | a real query | **≤25%** | YES (2026-09-28, spec-15 R2) | report it; the cap is the hook's, not this spec's |
| relational wins still present (q6 shape) | fixture | **present** | YES (2026-09-28) | the fix went too far — a regression, revert |

- **Re-review**: after landing, run spec-17's order-averaged re-judge **again** and compare. The whole point of
  this spec is that the graph's GAIN should rise from its current order-corrected baseline once the noise is gone.
  That comparison is the evidence that the graph now helps — the goal stated at the top.
