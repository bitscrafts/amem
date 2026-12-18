# Paper protocols — P1 (deployed push-memory) and P2 (order-balanced judged gates)

> **Status: protocol (not a result).** Pre-registered design records for the two paper candidates ranked
> first in `OPUS-REVIEW-context-quality-paper-2026-12-17.md` §6. Nothing here is a measurement; the bars
> below are fixed before any arm runs and may not be moved after seeing a result. Queue: OPS-028 (P1),
> OPS-029 (P2).

## P1 — What a deployed push-memory actually injects (empirical / system paper)

**The claim under test.** In a deployed agent memory that pushes context into every model call, the
injected bytes are dominated by (a) vacuous queries (user continuations, process notices), (b) the
agent's own telemetry (`workspace/activity/*`), and (c) recency rather than relevance — and fixing those
three changes task outcomes measurably.

**Already measured (2026-12-17, before the fix).** 30-day access log: 47.5 % of firings low-content;
40-query replay through the hook path: 60.8 % of injected slots telemetry, 19/40 all-telemetry sets;
recency dominates (RRF × decay: RRF spread ≤ 2.6×, decay spread 10×); graph header citing a superseded
number; hook median 1.3–1.9 s. Fixes deployed in `9321871`, `c8a882a`, `142d19b` (task-anchored query,
telemetry exclusion k=10→3, `_all`, honest header, knowledge-only no-loss rate).

**Arms (all on the same task set and same model):**

| arm | injection |
|---|---|
| A0 | off (search results not injected; `AGENT_MEMORY_GRAPH_IN_CONTEXT=0` and search block suppressed) |
| A1 | pre-fix behaviour (raw-message query, no telemetry filter, graph on) |
| A2 | post-fix (task-anchored query, telemetry filter, graph lane with honest header) |
| A3 | A2 with graph lane off (isolates the lane) |
| A4 | A2 with a fixed token budget cap (e.g. 300 tokens) to test adaptive budgeting |

**Task set.** A fixed, auditable set drawn from real traffic (≥ 40 tasks, ≥ 40 % traffic-drawn
non-telemetry; stratified by task length and by whether the task names files/keys). Synthetic replay
corpus built from the access log with PII redaction. Every task answered twice in a balanced order
(Arm, then control) to remove position effects.

**Endpoint metrics (per task, paired).** Task success (rubric judged, blinded to arm), turns, tool calls,
wall time, prompt tokens in/out (`usage` from provider), injected chars/tokens, cache_read tokens
(prefix effects reported separately, not as per-turn prefill). Utility per 1 000 injected tokens.

**Pre-registered bar.** Primary: net prompt-token reduction ≥ 25 % at A2 vs A1 with task success
non-inferior (difference ≥ −3 pp, 95 % CI lower bound above −5 pp). Secondary: at least one arm with
success strictly above A0 (lower CI > 0). If A2 fails non-inferiority the fix is reverted and the
negative result reported.

**Threats.** Single deployment / single operator (external validity); provider cache reuse; judge bias
(mitigated by blind rubric + paired order + two judges); provider quota windows; task difficulty
variance. **Privacy:** publish only aggregate numbers, redacted task examples, and the code with a
synthetic seed corpus; never the live store.

## P2 — Pre-registered, order-balanced judged gates for context-lane decisions (methodology / negative result)

**The claim under test.** Context-injection quality gates are routinely invalidated by position bias
and post-hoc bar changes; a pre-registered, two-order, two-judge protocol with retained raw readings
makes the decision reproducible and turns a "+0.44 vs +0.50" style result into a usable verdict.

**Design.** ≥ 80 questions (gold set 24 repaired + ≥ 56 traffic-drawn, stratified); each question
answered under the arm and the control in both orders (arm-first, control-first); two independent
judges (different model families) scored 0–10 for the judged delta; bootstrap 95 % CI over questions;
two-sided sign test on paired deltas; judge agreement reported (Cohen's κ or Spearman). Raw judge
readings retained as JSONL (not only the summary). Pre-registered bar fixed before the run (e.g.
lower CI of mean delta > 0.50 on the 0–10 scale; exact bar recorded in the protocol commit). Position
bias estimated directly as the mean difference between orderings; if |position bias| > |effect| the
verdict is INVALID, not PASS.

**Evidence of the defect.** The G5 run (2026-09-27) reported +0.44 vs +0.50 from a single-order judge
with no retained raw readings; re-analysis showed a position component larger than the effect. This
paper is the methodology note: the re-run, the order-balanced estimate (+0.375 order-averaged; lane-h1
+0.075, 4W/6L/30T), and the protocol that would have caught it.

**Artefacts.** `docs/ops/MEASUREMENT-HARNESS.md` (label-free no-loss probe + importance shuffle),
`docs/ops/GRAPH-LANE-GOLD-2026-12-16.jsonl` (repaired), `docs/ops/OPUS-REVIEW-context-quality-paper-2026-12-17.md`
§3.3 (protocol sketch). Queue: OPS-029.

**Pre-registration mechanics.** Commit the protocol document (bar, task set hash, judges, seed)
before dispatching arms; any change after that is a new versioned protocol with its own commit, and
the earlier bar is reported as well.
