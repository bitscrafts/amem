# Handoff: agent-memory (`amem`) — retention law landed; memory-quality roadmap underway

**Date**: 2026-09-22
**Status**: **GREEN** — spec-02 and spec-03 (all 3 parts) implemented, verified,
deployed. Production is on `0.1.0+acc9098`. The memory-design roadmap has its
first three stages landed; five remain and are known-planned, not defects.
**Repo**: `/projects/amem` · latest `acc9098`; tree clean.
**Deployed**: lnx `10.10.10.217`, one native process `amem` on `:7420`,
`amem 0.1.0+acc9098` (clean, `git_dirty=false`), ~1060 live items.

Supersedes the handoff dated 2026-09-21 (repo state `5ccc5f6`).

## What this session (2026-09-21/22) did

### 1. spec-02 — the knowledge-loss regression and its edges

An opus review of `e8c42d4` found that the truncation-recovery **fallback was
silently destructive**: the merge schema emits `merged_content` first and it is
the only required field, so a repaired *fragment* parsed as a valid
`MergedContent`; `apply_merge` then overwrote a live item's content with cut-off
text and replaced its tags with `[]`, dropping the `type:` tag. The re-review of
my first fix found the same path survived one level deeper (a repaired *retry*
was still accepted). Final contract: **recovery by retry only, never by salvage.**

```
3466eb1  fix(llm): close the truncated-merge knowledge-loss path; retry on length stops
```

- no fragment is returned from either attempt; a failed retry is `Ok(None)`
- the retry also fires on `done_reason`/`finish_reason == "length"` (the
  empty-body C31 shape a structural walk cannot detect)
- the retry goes through `complete_with_budget` → inherits 429/5xx backoff, and
  a transport failure is an `Err` (`call_failures`), not a misleading `unparseable`
- hold keys are order-independent; `amem-hold` is excluded from the corpus
- **a KEY-SET parity test caught a second, unknown drift**: `tombstone_rebuild_triggered`
  was counted in core and never reached the REST DTO

### 2. spec-03 — the retention law (opus memory-design stages 0–2)

The design review's finding: decay is keyed on **age since last WRITE**, so a
true fact that is never re-stated is archived at ~98 days (importance 0.5) while
churn — anything constantly re-written — lives forever. The same multiplier also
scaled query-time ranking, so a 180-day-old item ranked at ×0.0146 and was
unretrievable long before archival.

```
a49d229  feat(consolidate): pinned items are spared from decay archival (part 1)
b03a7fd  test(search): RED tests for the retention-law half-life ladder (part 2)
c96b68f  feat(search): per-kind retention half-life + query-time decay floor (part 2)
acc9098  fix(cron): keep archived items for 365 days instead of 14 (part 3)
f0450ae  docs(specs): spec-03 in 3 parts + shared conventions
```

- **`pinned`** tag: never archived by decay; `memories_pinned_skipped` counts the
  candidates spared (inside the decay-floor branch, so it counts only real ones)
- **`half_life_for`** ladder: rule/decision/architecture/spec/strategy 365d,
  synthesis/summary 180d, finding/insight/research/review/paper/doc/experiment
  90d, fix/incident/task/validation/benchmark/ops 45d, activity/note 14d;
  **absent/unknown `type:` falls back to the default**, so untagged items decay
  exactly as before. `Global` scope doubles.
- **`query_decay_floor`**: `floor + (1-floor)·0.5^(age/H)`, 0.3 durable / 0.1
  otherwise — recency still wins ties, it just stops erasing
- **`archive_grace_days 14 → 365`** in the cron body (host installed, rollback
  kept, hash `e83fdebfc151e894` matched)

**Honest scope on the grace change:** the hard-delete had **never fired** —
`hard_deleted=0` in all five recorded runs and the newest item was 70 days old.
It is insurance against a latent risk, not a fix for observed loss.

## Verified live (production, `:7420`)

| probe | result |
|---|---|
| health `build_id` | `0.1.0+acc9098`, `git_dirty=false` (always compare `health.build_id`, never `--version` — a swapped file keeps the old inode) |
| post-deploy cron | `rescored=278 typed=25 archived=51 hard_deleted=0 plans_merged=51 plans_held=144 unparseable=7/242 call_failures=0 lint_issues=450` |
| `unparseable` after the retry work | `7 of 242` (was 24–33 of 301 before) |
| spec-03 tests | 10 added, each falsified by reverting its fix |
| control-test proof | with the over-application bug planted (archive nothing), R1 **passes** and R2 **catches it** |
| rollback copies | `amem.rollback-e8c42d4-20260922-003415`, `amem.rollback-a4d6d6c`, `amem.rollback-c2f759b`, cron `.rollback-pre-grace-20260922-001830` |

## Not built (known-planned, from the C39 memory-design roadmap)

Stages 3–7: the `USAGE` read-side-counter table (`retrieved_count`,
`last_retrieved_at`, `acted_on`), the measurement harness (ledger-mined recall@k
with a shuffled-importance control and a no-loss probe), condense-before-evict
with a `COLD` table, the synthesis/proposals pass, supersession records, and the
dream pass. These are **not defects** — do not re-derive them as findings.

Report: `docs/04-development/2026-09-21-opus-memory-design-review.txt`.

## Next steps

1. Re-analysis in flight: opus resumed on session `a3981d76` to verify the
   spec-02/03 work against the deployed tree.
2. Then build stage 3 (`USAGE` table) — it is the prerequisite the design names
   for principled decay and for free evaluation labels.
3. `graphify update .` after any code change (graph is local, gitignored).

## Harness lessons this session (cost real time)

- **Never trust a weak model's exit code.** nemotron-3-nano:30b exited 0 three
  times having made **zero edits** (it printed a JSON plan or a bare
  `{"action":"read"}` as text instead of calling tools). Always assert
  `git diff --stat` is non-empty and run the tests.
- **It once deleted 117 lines** (plus 31 later) — commit tests BEFORE dispatching
  so a file-nuke is recoverable, and verify any restore with
  `git hash-object <file>` vs `git rev-parse HEAD:<file>` (a plain
  `git checkout --` raced a live writer and silently restored a mid-write state).
- **`pgrep -f "pi --provider"` self-matches the probe shell** — filter
  `grep -v hermes-snap` or you will report a phantom RUNNING process.
- **Token volume is not billed cost**, and a quota bar dropping is not evidence
  about any model: the Ollama weekly reset is **Sunday 21:00 local**
  (00:00 UTC Monday), the Anthropic one **Monday 07:00 local** (10:00 UTC).
