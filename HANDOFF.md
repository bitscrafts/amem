# HANDOFF — amem

**Intervention CLOSED 2026-09-24.** Status: **PRODUCTION READY** (two recorded non-blockers).
Repo `/projects/amem`. Production `0.1.0+028bc2a`, `dirty=false`.

## State

```
HEAD       0f34406 · repo clean · 26 commits this intervention
PRODUCTION 0.1.0+028bc2a · 1163 items · one process · active
           028bc2a IS the last commit that touched code (the 3 after are docs),
           so production runs the HEAD code
SUITE      360 pass / 0 fail (39 binaries) · clippy 25 · fmt 147
REGISTER   /projects/docs/01-overview/OPEN-REGISTER.md — 85 rows, 0 malformed
TIMERS     5 enabled, all UTC: 05:00 consolidate · 05:30 backup · 05:45 gate
           · 07:00 health · 08:05 metrics
DOCS       ARCHITECTURE.md 597 · docs/ops/ 14 files · 45 links resolve
```

## The five subsystems

| | state |
|---|---|
| **consolidation** | RUNS nightly. Last `2026-09-24T04:07Z`, `call_failures=0` |
| **synthesis** | WORKS and is NOW enabled on the host cron (`written=7`, `call_failures=0`). It had never run because `deploy-amem.sh` syncs the BINARY only, not the `deploy/` scripts — now synced and sha-verified |
| **condense** (spec-08) | COMPLETE, **OFF by design**. `evict_archived` defaults false, `memories_hard_deleted=0` every logged night. E0–E3 evidence gathered; enabling is a human decision on the measured E2 loss |
| **graph** | MAINTAINED but **NOT READ** by any production retrieval path. C48 measured its lane at 6.9% and deliberately did not ship it |
| **backup / restore** | 10 generations, `KEEP_DAILY=7 WEEKLY=4`; **restore VERIFIED** (C83) |

## What closed in the final push

* **C83 — restore verified.** Was the last unwritten readiness criterion: ten backups
  existed and nobody had ever restored one. Tested on a clean copy — manifest `25/25 OK`
  on the pristine directory, restored store opens at `items=1140` (exactly the manifest
  figure), answers search, passes the gate (`0.146491 <= 0.17`). Procedure now in
  [`docs/ops/DISASTER-RECOVERY.md`](docs/ops/DISASTER-RECOVERY.md).
* **C77 — the archive overwrite is now COUNTED** (`028bc2a`). `archive_item` reads
  before it writes; the counter reaches report → DTO → cron. `overwrite_suspects = 42`
  measured on a copy. The write still overwrites — by design, since refusing or
  append-only is a schema decision.
* **Synthesis enabled for real.** The host cron script was stale; the repo had
  `"synthesise":true` and the host did not.

## MY OWN INCIDENT, recorded plainly (C82)

I repeated the 2026-09-20 incident: probed `POST /v1/memory/consolidate` against the
**live** service three times "just for the status code". `HTTP 000` was read as "auth
blocked"; it meant "the consolidation is running". Five runs fired, 100+ LLM calls, the
store was written. `live_items 1181 → 1161`, `ARCHIVE 956 → 980`. **Nothing was
permanently lost** (`hard_deleted = 0`, archived bodies intact in their envelopes,
365-day grace, pre-error backup available) and the gate after the event passed.

The lesson was already in amem and I read it *today*, then failed to connect it to the
probe. **Rule, restated: probe a write-capable endpoint only against a copy on a spare
port; and when a probe returns an unexpected code, ask what ACTUALLY happened before
moving on.**

## Non-blockers remaining (all recorded, none blocks production)

```
C82  POST consolidate is destructive without confirmation — a real design finding
C77  the overwrite is counted but not stopped
C78  the no-loss gate cannot see the archive
C80  the spec's E0(b) equality is unsatisfiable by any measurement (needs opus)
C75  latent fulltext hole · C76 weak N3 test · C72 pre-existing flake
C81  the 410 EOL misclassification — a HERMES infra defect, fix REVERTED per scope rule
```

## Decisions left to the human

1. **Enable the eviction sweep?** The spec is explicit that this is not an exit
   criterion. The E2 evidence shows one key losing 5949 of 6350 chars.
2. **Turn off the concept graph?** It is maintained, costs rebuild time, and no
   retrieval path reads it (`concept_graph_enabled` exists for exactly this).
3. **Restore the 24 items my incident archived?** They can come back — but it is a
   data decision, not mine.

## Next steps for whoever picks this up

* The Hermes-side findings (C81: a 410/EOL model is misclassified as `format_error`,
  so `model_not_found` handling never fires) belong to a Hermes intervention, not this
  project.
* `deploy-amem.sh` does NOT sync `deploy/` scripts. Any script change needs a manual
  sync + sha check, or the deploy script should be extended to do it.
