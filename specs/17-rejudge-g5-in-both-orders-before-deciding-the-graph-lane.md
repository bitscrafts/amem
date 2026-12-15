# amem — spec-17: re-judge the 40 G5 materials in BOTH orders before any product decision on the graph lane
#: depends=- status=pending block=-

- **Project**: `/projects/amem`
- **Priority**: the current graph-lane verdict (+0.44 vs +0.50, FAIL) was measured with a **slot-order confound** — slot B won 10 of 13 decisive calls — so the number deciding a shipped feature may be a judge artefact.
- **Status**: READY TO DISPATCH (authored 2026-09-28; this is a MEASUREMENT, not a code change)
- **Source**: `docs/04-development/2026-09-27-amem-whole-codebase-review-and-improvement-report.md` §2.2 (Q2) and §F5
- **Depends-On**: none. This re-uses existing artifacts; it does not need the injection changes.

---

## Verified Premises

- **CONFIRMED** `docs/04-development/2026-09-27-...report.md:478-487` — the position-bias forensics: across the
  13 decisive questions **slot B won 10**; graph in slot B (no swap) **6W/0L**; graph in slot A **2W/2L** plus 2
  confounded losses. "Alternating the swap cancels the bias in the mean, but not per question."
- **CONFIRMED** `:487` — CLEAN 8W/2L, one-sided sign test **p ≈ 0.055**, mean **+0.44** against a **+0.50** bar;
  the report's own reading is *"small, probably positive, not established"*.
- **CONFIRMED** `/projects/_tmp/eg/scores.jsonl` — **40 lines**, each `{"id", "base", "graph", "swap"}`; the raw
  artifact the re-judge must re-analyse (and the file this spec's criterion 1 reads).
- **CONFIRMED** the grader exists and is the one that produced those scores:
  `crates/core/examples/entity_grade.rs`, invoked as
  `entity_grade <corpus> <questions.jsonl> <N> --ingest-scores <scores.jsonl>` (see
  `specs/checks/13-grade-via-claude.sh` and `/projects/_tmp/spec13-verify-20260927T124732Z.txt`, criterion R5).
- **CONFIRMED** `/projects/_tmp/eval-questions.jsonl` — **40 lines**, the question set.
- **INFERRED** the per-question pairing of the 40 scores to the 40 questions is by `id` order (both files are
  line-ordered and `id` is 0-based sequential). The implementer must assert this, not assume it: criterion 2
  fails if any `id` is missing or duplicated.

---

## THE GOAL THIS SERVES (read first)

**Our goal is a fully functional memory whose GRAPH helps answer queries** — not a memory with a graph switched on,
and not a graph retired because one measurement came in low. The graph lane exists to make retrieval better for
relational, entity-centric and truncation-limited questions; where it loses today (§2.2) the losses have named,
fixable causes. So the purpose of this measurement is **to establish the true baseline and to identify WHICH
failure class to fix first** — never to justify switching the lane off.

## Overview

The graph lane ships on a number that was measured under a **confound the report itself documents**. G5 gave the
graph arm +0.44 against a +0.50 bar, and that FAIL is currently carried inside the injected block as a warning to
the model. But the same report shows the judge preferred **slot B in 10 of 13 decisive calls**, and the graph was
in slot B for most of them. Swapping *across questions* cancels that in the mean; it does **not** cancel it *per
question* — so a per-question average of single-order scores is exactly the statistic most exposed to it.

This spec removes the confound by re-judging **every question in both orders** (base|graph and graph|base) and
scoring each question by the **average of its two orderings**. That is the measurement the report asks for
(`:498`), it needs no production change, and its outcome decides the lane:

- **>= +0.50** → the earlier FAIL was a judge artefact; the lane is already earning its place. Next: widen what it
  contributes (spec-23's fixes), because the ceiling is now the graph's coverage, not its ranking.
- **between +0.25 and +0.50** → the lane is a real but modest positive. **Keep it on**, and take spec-23's fixes —
  they target exactly the loss classes this measurement will expose.
- **< +0.25** → the lane is currently a net cost. **This is a signal to FIX the graph, not to retire it** (the goal
  above). The report names the three causes; spec-23 addresses them, and this measurement says which to do first.

**In every branch the lane stays ON.** The only question this run answers is *how much the graph currently helps
once the order confound is removed, and which failure class dominates*. Switching it off is a product decision for
the user (it was their explicit call to enable it, register C117) and is out of scope here.

**What this spec is not**: it does not change the hook, the graph extraction, the ranking, or the injected block.
It measures and reports. A code change on the strength of the result is a *separate* spec (and belongs to the
user's product decision, not to the implementer).

---

## Requirements

### Functional

- **R1 (both orders)**: every one of the 40 questions is judged **twice** — once with base material in slot A and
  graph in slot B, once with the slots swapped — and the per-question score is the **mean of the two orderings**.
  An implementation that judges each question in one order and calls it done does not satisfy R1.
- **R2 (the gate, frozen)**: the report prints, from the order-averaged scores: population sizes (all / CLEAN),
  `mean(base)`, `mean(graph)`, `GAIN`, win/loss/tie, and the **VERDICT** against the pre-registered bar below.
  The bar is the report's, unchanged: **CLEAN GAIN >= +0.50 = PASS; < +0.25 = RETIRE; between = KEEP AS-IS**.
- **R3 (resumable, append-only)**: the two-order scores are written append-only to a NEW file
  (`/projects/_tmp/g5-rerun/order-scores.jsonl`), one line per (question, order), so an interrupted run resumes
  without re-spending calls. It must never overwrite `scores.jsonl` — that file is the first-order evidence the
  report cites.
- **R4 (no provider drift)**: every judge call goes through the same lane as spec-13 (Claude Code CLI). No
  ollama-cloud, no nvidia, no copilot. Exit criterion 5 proves it by absence of those endpoints/keys.

### Non-Functional

- **N1**: `scores.jsonl`, the question set, the corpus and the extraction outputs are **read-only inputs** — none
  may be modified (criterion 4 guards this).
- **N2**: no new runtime dependency; no change to `crates/` source (this is measurement tooling only).
- **N3**: the quality gate stays green and the test count may only go up.

---

## Architecture

```
  eval-questions.jsonl (40) ─┐
  c48-corpus + extraction ───┤
                             ├─► judge pass A:  base|graph   ─┐
                             │                                ├─► order-scores.jsonl (append-only, 80 lines)
                             └─► judge pass B:  graph|base   ─┘
                                                              │
                        per-question mean of the two orders ──┴─► report + VERDICT vs the frozen bar
```

**Key decision — average per question across orders, NOT average across questions.** The two candidate fixes for
position bias are (a) swap half the questions (what G5 did) and (b) judge every question in both orders. (a)
leaves each individual score biased and relies on the biases cancelling in the aggregate — which the report shows
they do *not* do per question (`:482`: "cancels the bias in the mean, but not per question"). (b) costs double the
calls and is the only form that removes the confound from the statistic being reported. **Rejected:** raising the
threshold to absorb the bias, and re-running only the "decisive" subset — both would leave the question open.

**What this spec is not**: not a re-extraction, not a new question set, not a production-shaped injection run (the
report explicitly defers that to a later, separate measurement, `:502`).

---

## TDD Contract

| id | check | given | expects |
|----|-------|-------|---------|
| R1 | `specs/checks/17-order-parity.sh` | `order-scores.jsonl` | exactly **80** lines = 40 ids × 2 orders; every id appears twice, once per order, no duplicates |
| R2 | `specs/checks/17-verdict.sh` | `order-scores.jsonl` | prints population sizes, means, GAIN, win/loss/tie and a `VERDICT:` line against the frozen bar; exits non-zero if the bar is not applied |
| R3 | `specs/checks/17-resumable.sh` | re-run with 20 lines present | dispatches only the missing (id, order) pairs; the existing lines are byte-identical afterwards |
| N1 | `specs/checks/17-inputs-readonly.sh` | sha256 of the four inputs before/after | unchanged |

**R1 is the acceptance test.** The plausible-but-wrong implementation is the one that loops questions and swaps
*every other one* (G5's shape) while writing 40 lines — it looks like a re-judge, it produces a plausible GAIN, and
it leaves the confound intact. R1 fails it on the line count and on the per-id pairing. **Falsify at the site the
check reaches:** generate a 40-line file from G5's own scores and confirm `17-order-parity.sh` FAILS on it.

---

## Exit Criteria

- [ ] `bash specs/checks/17-order-parity.sh` — 80 lines, 40 ids × 2 orders, no duplicates (R1)
- [ ] `bash specs/checks/17-verdict.sh` — prints the table and a `VERDICT:` line against the frozen bar (R2)
- [ ] `bash specs/checks/17-resumable.sh` — a second run adds only the missing pairs (R3)
- [ ] `bash specs/checks/17-inputs-readonly.sh` — the four inputs are byte-identical before/after (N1)
- [ ] `! grep -nE '(https?://[^ ]*(ollama|nvidia|anthropic)\.|OLLAMA_API_KEY|NVIDIA_API_KEY|SPIKE_BASE_URL)' specs/checks/17-*.sh` — no forbidden provider endpoint/key (R4)
- [ ] `cargo xtask lint && cargo xtask fmt` [guard] — gate green (N3)
- [ ] `[ "$(git diff --name-only -- crates/ | wc -l)" = "0" ]` [guard] — no source change (N2)

**Prose criteria**:

1. The report pastes the **order-averaged** table next to the original single-order table from `scores.jsonl`, so
   the reader can see exactly how much of the +0.44 was order effect.
2. Where a question's two orderings disagree by >= 4 points, list it explicitly — that is the order effect made
   visible, and it is the finding regardless of which way the verdict falls.
3. Raw per-line judge output is kept; no summed totals presented as evidence.

---

## Guardrails

- **G1 — do NOT edit this spec.** If it is wrong, STOP and report which premise failed.
- **G2 — do NOT commit.** Leave work in the working tree.
- **G3 — do NOT modify `scores.jsonl`, `eval-questions.jsonl`, the corpus, or the extraction outputs** (N1).
- **G4 — do NOT re-judge by editing the existing scores file**; write to the new path (R3).
- **G5 — no hardcoded absolute paths in anything committed**; run artifacts under `/projects/_tmp/`.
- **G6 — report raw output, never summed totals.**

### Error handling expectations

A judge call that fails (rate limit, unparseable reply) must **not** be scored as 0 and must **not** silently drop
the pair: it leaves no line and the run resumes it. The report must state how many pairs were judged and how many
remain — a run that quietly emits fewer than 80 lines is the failure mode the whole spec exists to prevent (R1).

---

## Files to Modify

| File | Change |
|------|--------|
| `specs/checks/17-order-parity.sh` | new — R1 |
| `specs/checks/17-verdict.sh` | new — R2 |
| `specs/checks/17-resumable.sh` | new — R3 |
| `specs/checks/17-inputs-readonly.sh` | new — N1 |
| `specs/checks/17-judge-both-orders.py` | new — the driver (resumable, append-only) |

**Not modified**: `crates/**`, `scores.jsonl`, `eval-questions.jsonl`, the hook, the deploy.

---

## Appendix — the finding as filed

`docs/04-development/2026-09-27-amem-whole-codebase-review-and-improvement-report.md` §2.2, verbatim on the decisive
point: *"The single discriminating measurement: re-judge the existing 40 G5 materials in both orders (80 sonnet
calls, under 1 hour) and average per question. If the graph arm's CLEAN mean gain stays below +0.25 with order
effects removed, retire the injection to opt-in-per-query. If it reaches >= +0.50, the FAIL was a judge artefact."*

---

## REVIEW-EXTENSION — provenance, gate, and inherited rules

- **Owner of judgement**: the orchestrator. **Executor**: claude+sonnet (it runs 80 judge calls; no judgement calls).
- **Read first, in this order**: the report §2.2, then `/projects/_tmp/eg/scores.jsonl`, `/projects/_tmp/eval-questions.jsonl`,
  then `crates/core/examples/entity_grade.rs` and `specs/checks/13-grade-via-claude.py`.
- **Labelling rule**: every Verified Premise above is marked **CONFIRMED** (read/ran) or **INFERRED** (reasoned).
- **Acceptance test + CONTROL**: `17-order-parity.sh` is R1's acceptance; its **control** is G5's own 40-line file,
  which must FAIL it. Without that control the check could pass on a file that never re-judged anything.
- **Gate, frozen in advance** (from the report — do not invent a new bar here):

| what is measured | corpus | threshold | decided before the run? | if it FAILS |
|---|---|---|---|---|
| CLEAN GAIN, order-averaged | the 40 G5 questions | `>= +0.50` strong · `+0.25..+0.50` modest · `< +0.25` weak | **YES (2026-09-28, the report's own bar)** | report it; the response is spec-23's fixes, NOT disablement (goal above) |

- **Re-review**: resume the review session and map the result back to §F5.
