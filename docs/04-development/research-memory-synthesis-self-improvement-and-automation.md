# Memory synthesis, self-improvement, and pipeline automation

**Status**: research + decision document. No code. For review.
**Date**: 2026-09-20
**Scope**: `amem` (the memory service) and the agent-side pipeline around it.
**Method**: (a) audited the live store and 75 nights of real consolidation
reports, (b) read the external 2025–2026 literature, (c) mapped our
implementation against both.

This document deliberately separates the **two kinds of work** the user framed:

- **Part A — tooling for our own work**: how *this workspace's* agents (hermes,
  pi, claude, the SDD harness) should capture, synthesize and reuse knowledge.
  Success = we stop re-learning things and stop repeating mistakes.
- **Part B — product feature**: what a *native* "memory that improves itself"
  capability would need to be, if amem is to offer it to anyone else.
  Success = a defensible, measurable property of the service.

They share machinery but have different acceptance tests, and conflating them is
how a tool becomes an unshippable research project.

---

## Part 0 — What we actually measured (grounding, not opinion)

The single most useful thing in this study was not a paper. It was the legacy
consolidation log: **75 real nightly runs**, recovered from a 47.5 MB file that
had been growing unrotated in the live data directory. Numbers below are
measured, not estimated.

### 0.1 The detector works; nothing downstream does

| Quantity | First run | Last run | Trajectory |
|---|---|---|---|
| `conflicts_detected` | 69 | 28 | **converged** (was 4264 mid-history, then the tightened detector landed) |
| `conflicts_false_positive` | 67 | 6 | converged |
| `semantic_duplicates_merged` | 0 | 55 | **started working** (cosine lane came online) |
| `memories_archived` | 0 | 56 | started working |
| `plans_merged` | 0 | 0 | **189 total, but 0 for the last 25 consecutive runs** |
| `lint_issues` | 0 | **763** | **monotonic growth, never actioned** |
| `memories_rescored` | n/a | **`null`** | **never ran in production** |

Read that bottom block carefully. The expensive, sophisticated parts — lexical
conflict detection, LLM validation, cosine merging — all work and have
converged. Two of the three things that would make the store *better over time*
have never once run:

1. **`plans_merged`: 189 merges across 25 of 75 runs, then a hard stop.** This
   is *not* "never worked" — it worked, peaked at 23–29 merges/night, and then
   went to **exactly 0 for the last 25 consecutive runs** (run 51 onward) while
   `llm_calls` stayed at 87–275/night. Two readings, and they must be
   distinguished before any design work:
   - **benign convergence** — the cosine lane (`semantic_duplicates_merged`
     34→95→149 in the tail) absorbed the mergeable pairs, leaving only pairs
     the validator judges false-positive, so `plans_merged = 0` is *correct*;
   - **silent regression** — a config/feature change stopped plan application.

   The tail's rising `semantic_duplicates_merged` (0 early → 149) supports the
   convergence reading. **Do not design around this until it is diagnosed.**
2. **`memories_rescored = null`** — the entire spec-01 Phase 1 re-scoring pass
   was implemented, gated 13/13, verified anti-vacuous, and **never enabled**,
   because `rescore_importance` defaults to `false` (R7, correct for safety) and
   the cron posted a bare `{}`. Shipped is not enabled. *(Fixed this session:
   the cron now sends `rescore_importance: true`.)*
3. **`lint_issues` 0 → 763, all one kind.** 763 of 763 are `missing_type` — the
   same items re-flagged every single night. Nothing consumes the lint output,
   so it is a report nobody reads, and it is what inflated the log to 47.5 MB.

### 0.1b The plan vocabulary is a stringly-typed contract that fails silently

Measured across 45,562 plans produced by the LLM over 75 nights:

| `recommended_action` | count | applied? |
|---|---|---|
| `keep_both` | 44,904 | n/a (no-op by design) |
| **`merge` (exact token)** | **353** | yes |
| exact `archive_a`/`archive_b`/`deprecate_a`/`deprecate_b`/`tag_conflict` | 109 | yes |
| **`mark_conditional`** | **68** | **no — no arm** |
| **prose starting `keep_both …`** | **82** | no |
| **prose starting `merge — …`** | **20** | **no — silently dropped** |
| `update_a` / `update_b` | 8 | no |
| `no_action`/`none`/`noop`/`no_merge`/`no_conflict`/… (7 spellings) | 12 | no |

Two distinct defects, both invisible:

- **The matcher is exact-token equality** (`plan.recommended_action.as_str()`
  matched against literals). The model routinely answers with a *sentence* —
  `"merge — Update Item A's schedule description to match…"` — and the `_ =>`
  arm treats it as a no-op. **20 genuine merges were silently discarded this
  way.** The prompt asks for a token; the model sometimes returns prose; the
  system neither applies nor complains.
- **`auto_resolvable` is supplied by the LLM itself** — parsed straight from its
  own JSON (`types.rs:339`), and it came back `true` for **45,462 of 45,562**
  plans. The model is deciding which of its own plans may be applied
  automatically without human review. That is a governance property, not a
  parsing detail, and it deserves an explicit decision: allowlist the action →
  `auto_resolvable` mapping in code instead of trusting the field.

Neither defect announces itself. Both are the same class as §0.2.

### 0.2 A silent-failure mode nobody had noticed

Three nights in the history show `conflicts_detected ≈ 3000`, `validated = 0`,
`false_positive = 0`, but `llm_calls_made ≈ detected + 27`. The LLM calls were
*made* and returned *no verdicts*.

**A night where the validator failed is byte-identical in the report to a night
with nothing to validate.** The run returns HTTP 200, the cron exits 0, and the
summary says `conflicts=3302 false_pos=0` — which reads like "3302 conflicts,
all real" and is actually "the model never answered".

This is the same defect class as the retired two-process topology and the
`{status:"ok"}` health body: **the system cannot distinguish "fine" from
"broken" from the outside.** It is the highest-value single fix in this
document, because every other improvement is unmeasurable until failures are
visible.

### 0.3 Storage and cost reality

- Store: 915 live items, 463 archived, ~1.3 GB on disk (dominated by vectors +
  tantivy index, not text).
- Log: 47.5 MB **per run** before rotation; now 7.8 MB gzipped, bounded at
  `KEEP × 1 run`, and moved out of the data directory.
- Cost per pass: `llm_calls ≈ conflicts_detected + 30`, ~14 K tokens at 18
  conflicts; at the old loose-detector peak (~4300) this was ~6 M tokens/night.
- Config: `nemotron-3-nano:30b-cloud`, `num_predict: 256`, `max_concurrent: 4`.
  *(The `llm-config.json` on the host contains a live API key in plaintext —
  flagged separately, not reproduced here.)*

---

## Part 1 — What the field has converged on

Five sources, condensed to the claims that change a decision here.

**1. Memory is a write–manage–read loop, and "manage" is where systems fail.**
The 2026 survey *Memory for Autonomous LLM Agents* formalizes memory as
write–manage–read coupled to perception and action, and names the open
challenges as **continual consolidation, causally grounded retrieval,
trustworthy reflection, and learned forgetting**. Notably, "learned forgetting"
— not "better storage" — is listed as a frontier. Our system does the write and
read well and treats manage as a nightly batch job.

**2. Consolidation needs two distinct phases, not one.** SCM (*Sleep-Consolidated
Memory*, 2026) separates **NREM** (strengthen important associations —
compression) from **REM** (generate *novel* connections — recombination), plus
**intentional value-based forgetting**, and reports ~90.9% noise reduction with
adaptive forgetting. Our pipeline is **pure NREM**: it merges duplicates and
decays importance. It never *synthesizes* — no step produces a memory that
wasn't in the input. That is the "better synthesis" question, answered
concretely: we are missing the REM half.

**3. Importance should be multi-dimensional, not a scalar.** SCM tags each
concept with novelty, emotional valence, task relevance and repetition
frequency. We carry a single `f32` that is **only ever decayed downward or
`max()`-ed on merge** — so it encodes "how confident/loud was this when written"
and nothing about whether it proved useful.

**4. Offline compute is the right cost model — and it is now mainstream.**
"Sleep-time compute" (Leta, 2025) and, decisively, **Anthropic's *dreaming* for
Claude Managed Agents (May 2026)**: a *scheduled, asynchronous* process that
reviews past sessions, extracts cross-session patterns, and rewrites the memory
store — with **human review before adoption**, and **never modifying the raw
transcripts** (they stay intact for audit). Harvey reported ~6× task completion.
This is the strongest external validation of the direction. It also supplies two
design constraints worth copying verbatim: *never mutate the source record*, and
*make the synthesized layer human-reviewable before it is trusted*.

**5. Self-improvement needs an eval half.** Two independent framings agree:
- Anthropic's **outcomes**: a *separate grader agent with fresh context*
  evaluates output against a rubric, because "agents asked to evaluate their own
  work tend to confidently praise it". Self-evaluation in the same context
  window does not work.
- The memory↔evals loop: **memory accumulates, evals verify**; memory supplies
  eval cases, eval results become memory, and *the memory system itself is a
  thing to evaluate* (LoCoMo, LongMemEval, MemoryAgentBench, AMA-Bench).
- Karpathy's model-collapse warning supplies the constraint: training on your
  own samples narrows the distribution and makes you *worse*. So synthesis must
  preserve diversity — it must not recursively feed itself unreviewed output.

**6. Codex's memory design** validates one choice we should copy: generate
memories **after a session has been idle long enough**, not at session end,
skipping short or active sessions. That is our "idle-time" premise, independently
arrived at.

---

## Part 2 — Gap analysis: literature vs. what we have

| Capability | State of the art | amem today | Gap |
|---|---|---|---|
| Write | typed items, tags, scope | **good** (keys, tags, topics, scopes) | — |
| Read | hybrid RRF + decay | **good** (vector + BM25 + graph, +11% NDCG) | — |
| Duplicate merge | cosine + lexical | **working** (55/night) | — |
| **Apply conflict resolutions** | auto-apply or queue | worked (189 merges) → **0 for last 25 runs; 20 `merge` plans dropped by exact-match parsing** | **critical** |
| **Importance** | multi-dimensional, usage-grounded | scalar, decay-only, **never rescor ed** | **critical** |
| **Synthesis (REM)** | recombine, generalize, promote | **absent** — merges and decays only | **critical** |
| **Usage feedback** | track what was retrieved/used | **absent** — no read counters at all | **critical** |
| **Failure visibility** | verdicts vs. errors distinguishable | **indistinguishable** (§0.2) | **critical** |
| Forgetting | value-based, graduated | decay floor → archive → 14-day hard delete | partial |
| Typing/classification | inferred at write | **763 missing `type:` tags, never fixed** | high |
| Evaluation | benchmarks + regression | unit tests + benches, **no memory-quality metric** | high |
| Human review of synthesis | approve/reject/modify | **none** | high |
| Provenance | source-linked | `metadata.topic` indexed; `upsert` merges | partial |

The pattern is consistent and worth stating plainly: **we built an excellent
memory *storage and retrieval* system, and a *detection* system, and almost none
of a memory *improvement* system.** Every "critical" row is about turning
observation into action.

---

## Part 3 — What "better synthesis" concretely means

Six mechanisms, ordered by value-per-effort. "Synthesis" here means *producing
knowledge that was not explicitly stored*, which is the actual request. Today
zero of our mechanisms do that: merge picks a survivor, decay lowers a number,
archive moves a row.

**S1 — Typed write-path validation (kills the 763-item backlog at the source).**
The lint backlog is monotonically growing because classification is advisory and
retrospective. Move it to the write path: infer `type:` from content at write
time, with a small allowlist, defaulting to `finding`, and store it. The 763
existing items then get a one-time backfill. This is the cheapest large win
available — it removes the report that inflates the log and makes every
downstream filter (search-with-type, catalog) usable. *Non-chosen option*: keep
it advisory and add a "lint fixer" job — rejected, because a job that repairs
what the writer should have written is a permanent tax.

**S2 — Make the plan contract robust, and diagnose the stop.**
Two separate jobs:
- **Parsing**: normalize `recommended_action` before matching (take the leading
  token, lowercase, strip trailing punctuation) and — crucially — **count and
  report every plan whose action did not match an arm**, instead of discarding
  it into `_ =>`. 20 real merges were lost silently; the fix is a normalizer plus
  a `plans_unrecognized` counter, so the class of loss becomes visible.
- **Governance**: stop trusting the LLM's own `auto_resolvable` (it returned
  `true` 45,462/45,562 times). Derive it in code from an allowlist of
  (action → auto-apply permitted), and let the model *suggest* rather than
  *authorize*.
- **Diagnosis**: determine whether the 25-run stop is benign convergence (the
  cosine lane absorbed the merges) or a regression. Do this **before** designing
  new behavior — designing around an undiagnosed stop risks building on a bug.

**S3 — Generalization / promotion (the genuine REM analogue).**
When N independent items across different topics share a recurring pattern,
*produce a new item that states the generalization* and link to its evidence.
This is the single capability that matches what Anthropic's dreaming actually
does ("patterns a single agent can't see on its own") and what SCM's REM phase
does. It is also the one where the collapse risk lives, so it must be:
- evidence-linked (every synthesized item cites its source keys),
- reviewable before adoption,
- diversity-preserving (never synthesize from synthesized items only — a
  provenance flag, and a depth limit, are enough).

**S4 — Usage-grounded importance (makes the score mean something).**
Add read-side counters (`retrieved_count`, `last_retrieved_at`, and — the
interesting one — `acted_on` where the caller can signal it) and let importance
be a function of *observed usefulness*, not just author confidence and age.
This is the prerequisite for S5 and for any ranking improvement. It is also the
only way to make "decay" principled: an item retrieved 40 times should not decay
like one never read. Cost is low (a write per read, batched); the design cost is
in *what counts as use*.

**S5 — Value-based forgetting (replace the age proxy).**
Today: importance < `decay_floor` → archive → hard-delete after 14 days. That
proxy deletes rarely-used-but-critical items and keeps frequently-recalled
trivia. With S4 in place, forgetting can be driven by (low usefulness × low
recurrence × age), and — critically — **archived items should be summarizable
rather than only deletable**: a nightly step that collapses a set of dying items
into one durable "what we learned, and stopped needing" note loses far less
knowledge per byte than deletion.

**S6 — Contradiction resolution, not just detection.**
We detect and adjudicate conflicts but never reconcile them in the store.
The valuable artifact is a *temporal* resolution: "we believed X until date D,
now Y, because Z" — which preserves the discarded option (a standing user
preference on this project) instead of silently overwriting it.

**Deliberately not recommended:** a second vector backend, a larger embedding
model, or moving off redb. Nothing in the data suggests retrieval is the
bottleneck; the bottleneck is that the manage-half produces no durable change.

---

## Part 4 — What self-improvement actually requires

"Self-improving" is a claim that must survive measurement. Five requirements, in
dependency order.

**R1 — Failure must be distinguishable from success.** (§0.2.) Before anything
else: a validator that produces zero verdicts must be an error, not a zero
count. Every metric in this document is untrustworthy until this is fixed.

**R2 — The memory system must be evaluated, not just the agent.** Choose a
metric that is cheap, repeatable and *sensitive to memory changes*:
- **Retrieval quality**: recall@k / MRR on a held-out set of real past queries
  with known-good target keys (we can mine these from `workspace/activity` — the
  ledger records what was retrieved, so this set is free).
- **Consolidation safety**: no-loss invariant (nothing hard-deleted while
  referenced), no-corruption invariant (merge preserves union of tags/topics).
- **Synthesis precision**: fraction of synthesized items a grader agent judges
  as *supported by their cited evidence* (the "outcomes" pattern: a grader with
  fresh context, never the synthesizer grading itself).

**R3 — Feedback must be a loop, not a log.** The distinction matters: today we
emit a nightly report *nobody consumes* (which is exactly why the lint backlog is
763). Every emitted signal needs a consumer and a deadline — either an automatic
action or a register row. "Report produced but not consumed" is the failure mode
this whole document is about.

**R4 — Idle-time is the right trigger, and it should be state-aware.** Codex
generates after idle; we run at 03:00. Better: trigger on *idleness + pressure*
(new items since last pass above a threshold), so a quiet week costs nothing and
a heavy session gets synthesized promptly. The pipeline must also be
**interruptible and resumable** — a pass that dies mid-way must not leave the
store in a half-synthesized state (see §0.2: we currently cannot even tell).

**R5 — Human review before adoption for anything synthesized.** This is the
convergent finding across Anthropic's dreaming, SCM's self-model, and Karpathy's
collapse warning. The mechanism is a **quarantine/proposal area**: synthesis
writes *proposals*, a human (or a separate grader with fresh context) promotes
them. This preserves the "never delete the discarded option" principle and makes
the improvement auditable.

**The honest caveat**: R2's metrics are the hard part, and they are worth more
than the synthesis itself. A system that synthesizes confidently with no
measurement is a system that will silently corrupt its own knowledge base — and
we have already seen that happen once at a smaller scale (the two-store defect,
where both halves reported healthy).

---

## Part 5 — How to automate the pipeline

Target shape. Today it is one 03:00 POST of `{}` to a mutating endpoint with the
output appended to an unrotated log.

```
        (session ends)                (idle + pressure)
              │                              │
              ▼                              ▼
   ┌──────────────────┐         ┌──────────────────────────┐
   │ WRITE PATH       │         │ SCHEDULER (idle-aware)    │
   │ type inference   │         │  gate: service up?        │
   │ scope + tags     │         │  gate: enough new items?  │
   └────────┬─────────┘         └────────────┬─────────────┘
            │                                │
            │                                ▼
            │              ┌────────────────────────────────────┐
            │              │ STAGE 1  NREM: dedupe, decay,      │
            │              │          archive, APPLY PLANS      │
            │              │          (must report failures)    │
            │              └────────────┬───────────────────────┘
            │                           │
            │                           ▼
            │              ┌────────────────────────────────────┐
            │              │ STAGE 2  REM: generalize / promote │
            │              │  → writes PROPOSALS (quarantine)   │
            │              │  → cites evidence keys, depth ≤ 1  │
            │              └────────────┬───────────────────────┘
            │                           │
            │                           ▼
            │              ┌────────────────────────────────────┐
            │              │ STAGE 3  REVIEW: grader agent      │
            │              │  (fresh context) + human promote   │
            │              └────────────┬───────────────────────┘
            │                           │
            ▼                           ▼
   ┌───────────────────────────────────────────────────────────┐
   │ METRICS: recall@k, no-loss, synthesis precision → register │
   └───────────────────────────────────────────────────────────┘
```

Automation requirements, each grounded in something that already hurt us:

**A1 — Bounded, rotated, compressed logs, outside the data directory.**
Done this session: 47.5 MB/run → bounded `KEEP` generations, gzipped (~6:1),
written to `~/.local/state/amem/`, plus a one-line human summary per run so
"what happened last night" needs no 47 MB parse. **Also fixed**: the old
`>>`-append produced *concatenated JSON*, not JSONL — invalid as a document,
parseable only with a streaming decoder. The writer now emits true JSONL.

**A2 — Fail loudly; never report an unreachable service as success.**
The wrapper gates on `/v1/health` first, exits `1` when the service is down and
`2` on a non-JSON/HTTP failure, and writes the failure into the summary log. It
was tested against stubs for all three paths (ok / unreachable / non-JSON),
never against production, because `consolidate` mutates. *(Lesson already paid
for once this session: a mutating endpoint must never be probed on live.)*

**A3 — Staged, independently failable passes.** NREM and REM must be separate
invocations with separate reports, so a REM failure cannot silently zero an NREM
result and vice versa.

**A4 — Idempotence is a safety property, not a nicety.** The re-scoring pass is
already `max()`-based so a nightly rerun is safe (R5 of spec-01). Every new
stage needs the same proof, because cron reruns, retries and a human running it
manually all happen.

**A5 — A single place a human looks.** The summary log plus one register row is
enough; a second dashboard is a second thing to go stale.

---

## Part 6 — Decision forks (chosen vs. discarded)

Per standing practice: the rejected options are recorded, not just the pick.

| # | Fork | Recommended | Discarded, and why |
|---|---|---|---|
| F1 | Where synthesis lives | **In amem, as a staged pass with a proposal area** | (a) In the agent's session — discarded: it is the "split focus" problem Anthropic names; the agent should not curate while working. (b) A separate downstream service reading the store — discarded: a second store/process is exactly the defect we just retired. |
| F2 | Auto-apply vs. review synthesized items | **Proposals + grader + human promote** | Auto-apply — discarded: no measurement exists yet, and the collapse risk is real (Karpathy). |
| F3 | Importance model | **Multi-dimensional + usage-grounded** | Keep scalar and just rescore it — discarded: rescoring a confidence-only scalar cannot represent usefulness; it would raise loud-but-useless memories. |
| F4 | Forgetting policy | **Value-based, with summarization before deletion** | (a) Keep pure decay — discarded: deletes critical-but-rare. (b) Never delete — discarded: unbounded store, and search precision degrades. |
| F5 | Trigger | **Idle + pressure threshold, resumable** | Fixed 03:00 only — discarded: wastes a pass on quiet days and delays heavy ones; also fails to notice that it failed. |
| F6 | Evaluation | **Mined real queries (recall@k) + no-loss + grader-judged synthesis precision** | (a) Public benchmarks (LoCoMo etc.) — discarded *for now*: they do not measure our failure modes (consolidation safety, provenance), though they are the right thing for Part B. (b) No eval, ship anyway — discarded: that is the current state, and it produced 763 ignored lint issues. |
| F7 | Failure semantics | **Zero verdicts from a validator = error, non-zero exit** | Treat as 0 — discarded: indistinguishable from success (§0.2), the class of bug behind three of this project's worst defects. |
| F8 | Part A vs Part B scope | **Build Part A now; keep Part B's interface clean** | Build the general product first — discarded: we would be guessing at requirements we have not measured. |

---

## Part 7 — Ranked recommendations (all of them, in order)

Ordered by (value ÷ effort), with the dependency noted. Nothing here is
optional-by-taste; each closes a measured gap.

1. **R1/failure semantics** — validator returning zero verdicts must be an error
   with a non-zero exit and a summary line. *(Unblocks all measurement.)*
2. **S1/write-path `type:` inference + one-time backfill of 763 items.**
   *(Removes the log-inflating report; makes typed search usable.)*
3. **S2/diagnose the 25-run `plans_merged` stop, and normalize the action
   token + count unrecognized plans.** *(Turns silent discards into visible
   counters; may restore a writer.)*
4. **A1–A2/cron hardening** — *done this session* (rotation, JSONL, health gate,
   loud failures, `rescore_importance: true`). Verify tomorrow's summary line.
5. **S4/read-side counters** (`retrieved_count`, `last_retrieved_at`, `acted_on`).
   *(Prerequisite for S5, and for any credible ranking metric.)*
6. **R2/minimal eval: mine `workspace/activity` ledger for real queries → a
   recall@k regression set + no-loss invariant.** *(Makes every later change
   falsifiable.)*
7. **S3/generalization pass writing proposals with cited evidence + depth cap.**
   *(The actual "better synthesis"; needs 6 to be safe.)*
8. **R5/proposal review surface** (list, show, promote, reject) — plus the
   **ARCHIVE listing/restore route** already owed from the C19 follow-up (an
   archive you cannot inspect is indistinguishable from loss).
9. **S5/value-based forgetting + summarize-before-delete.**
10. **S6/temporal contradiction records** ("believed X until D, now Y, because
    Z") instead of silent overwrite.
11. **R4/state-aware idle trigger + resumable passes.**
12. **Secrets hygiene**: `llm-config.json` holds a plaintext API key on the host
    — move to an env/file with 0600, and confirm it is not captured by backups.
    *(Small, but it is a live credential.)*

---

## Part 8 — Open questions for review

1. **Is the 25-run `plans_merged == 0` benign convergence or a regression?**
   The cosine lane rose 0 → 149 in the same window, which supports convergence;
   but the exact-match drop of 20 genuine `merge` plans proves the apply path
   *is* lossy, so a regression is not ruled out. **Diagnose before designing.**
2. **Should `auto_resolvable` be the model's call at all?** It said `true` in
   99.8% of 45,562 plans. Recommend: code-side allowlist, model suggests only.
3. **What happens to `mark_conditional` (68 plans, no arm)?** Either implement
   it (it is the "annotate/annotate-both" action most of the prose answers were
   reaching for) or state explicitly that it is out of scope.
4. **What counts as "acted on"?** A retrieval is cheap to count but weak
   evidence of usefulness. Is a caller-signalled `acted_on` worth the interface
   change across three clients?
5. **Is Part A worth a spec, or a skill?** The capture/reuse half is arguably a
   *procedure* (how our agents write memory) more than a service feature.
6. **Does the proposal area live in the same store (as a scope) or beside it?**
   Same store risks proposals being retrieved as if trusted; a separate store
   re-creates the two-store risk unless the provenance flag is enforced.
7. **What is the review cadence for proposals?** Idle-time synthesis is only
   useful if a human promotes it; otherwise it is a fourth thing that
   accumulates unreviewed — which is precisely the 763-lint-issue failure again.
