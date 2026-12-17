# G5, judged in BOTH orders — the order-averaged verdict (spec-17, 2026-09-29)

> **Status: analysis (dated record).** Kept for provenance; it describes the state at its own date, not the current system — see `docs/INDEX.md` for the catalogue and `HANDOFF.md` for current state.

## Why this run exists

The G5 verdict on record (+0.44 on the clean population, bar >= +0.50) came from `13-grade-via-claude.py`,
which assigns each question's answer POSITION once, alternating by id:

```python
swap = (qid % 2) == 1   # graph answer sits at "A" for odd ids, "B" for even ids
```

Every question was therefore judged in exactly ONE order, and the report itself flagged the symptom: slot B
won 10 of 13 decisive calls. Measured directly in the on-record scores:

| position an answer was shown at | mean score |
|---|---|
| position A | 7.650 |
| position B | 8.325 |
| **slot-B advantage** | **+0.675** |

**The confound (+0.675) was larger than the effect being claimed (+0.44).** A single-order judge cannot
separate "the graph helps" from "the judge favours the second answer".

## What was run

`specs/checks/17-order-parity.py` judges **every question in both orders** — base-answer-first and
graph-answer-first — then averages the two readings per question, so a per-position bias enters both
readings with opposite sign and cancels within the question. 40 questions x (2 answers + 2 judge calls);
answers are reused across orders, so order-parity cost 40 extra judge calls, not 160.

- Frozen gate, set before the run from the project's own report: **+0.50**. Not moved after seeing numbers.
- Append-only readings (`/projects/_tmp/g5-rerun/order-readings.jsonl`, 80 lines = 40 x 2) so a re-run
  resumes and requests only missing pairs.
- Smoke-tested on 2 questions first (46 s) before spending the full run.

## The verdict

**Both populations, so the numbers compare with the record** (CLEAN = gold retrieved in top-k AND
graph-covered, exactly as `entity_grade` computes it — 36 of 40):

| population | n | base | graph | GAIN | w/l/t | slot bias (B−A) |
|---|---|---|---|---|---|---|
| ALL (confounded) | 40 | 7.825 | 8.175 | **+0.350** | 13/4/23 | +0.025 |
| **CLEAN (comparable)** | **36** | **8.153** | **8.528** | **+0.375** | **11/3/22** | **−0.014** |
| *on record, single-order, CLEAN* | *36* | *8.25* | *8.69* | *+0.44* | — | *(bias present)* |

The like-for-like comparison is CLEAN vs CLEAN: **+0.375 order-averaged against +0.44 single-order** — both
FAIL, and the difference is the confound's fingerprint. Note the slot bias on CLEAN is now **−0.014**: the
preference is gone, slightly negative, i.e. pure noise.

| measurement | value |
|---|---|
| population | 40 questions (all judged in both orders) |
| base mean | 7.825 |
| graph mean | 8.175 |
| **GAIN (graph - base)** | **+0.350** |
| bar | +0.50 |
| win / loss / tie | **13 / 4 / 23** |
| slot bias remaining | mean(A) 7.988 vs mean(B) 8.013 — **+0.025** (was +0.675) |
| **VERDICT** | **FAIL** — below the bar |

## What this changes, and what it does not

**The confound is gone.** The slot preference collapsed from **+0.675 to +0.025** once each question was
judged in both orders. That is the methodological result: the instrument now measures the material, not the
position.

**The graph's real, order-averaged gain is +0.350.** That is:
- **positive** — the graph's material does help more often than it hurts (13W / 4L, 23T);
- **larger** than the raw single-order gain of +0.175 over the same 40 questions;
- **still below** the +0.50 bar the project set for shipping the graph as a ranking lane.

**The honest conclusion: the graph does help, by about 0.35 on a 0-10 scale, and not enough to ship.**
The FAIL is not "the graph is useless" — it is "the graph's measured benefit does not clear the bar the
project set in advance for changing the query path". Two earlier readings of this data (raw +0.675 on the
confounded 40; +0.44 on the clean 36) are both superseded by this number, which is the first one free of the
positional confound.

## Reproduce

```bash
python3 /projects/amem/specs/checks/17-order-parity.py     # ~35 min; resumes if interrupted
cat /projects/_tmp/g5-rerun/verdict.json
```
Raw readings: `/projects/_tmp/g5-rerun/order-readings.jsonl` · judge prompts:
`/projects/_tmp/g5-rerun/grade-logs/q{id:03d}-judge-{order}.prompt.txt`
