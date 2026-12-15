# amem — spec-03: Retention law and protected items (part 3/3)
#: depends=- status=pending block=-

**Part 3 — stop the hard-delete.** Enables a long archive grace period so nothing
is destroyed while the retention law beds in. **No Rust change.**

- **Project**: `/projects/amem`
- **Conventions, baselines, guardrails, falsification rule**: `specs/03-retention-law-and-protected-items-SHARED.md` — read it first; this file does not restate it.
- **Status**: SPECIFIED
- **Depends-On**: parts 1 and 2 landed (this part only extends a grace period; it
  is safe alone, but it is sequenced last so the law is in place first)

---

## Verified Premises

Checked against the code and the host on 2026-09-21.

- `crates/core/src/consolidate.rs:1518-1528` — Step 4 hard-deletes archived items
  whose `archived_at < now - archive_grace_days`; the default is `14.0`
  (`consolidate.rs:141`).
- `crates/mcp/src/tools.rs:194,318` — **`archive_grace_days` is already an
  option** on the consolidation input: `pub archive_grace_days: Option<f64>`,
  mapped via `self.archive_grace_days.unwrap_or(d.archive_grace_days)`.
  No Rust change is needed to set it.
- `deploy/cron/amem-consolidate-cron.sh:50` — the nightly body is
  `OPTS="${AMEM_CONSOLIDATE_OPTS:-{\"rescore_importance\":true,\"infer_types\":true}}"`,
  posted to `POST /v1/memory/consolidate`. Adding a key here is sufficient.
- **Measured on the production host (2026-09-21):** `hard_deleted=0` in **all
  five** recorded summary lines; the newest item in the `workspace` topic is
  70 days old. **The hard-delete has never fired** — this is a latent risk, not
  an active bleed. Say so in the report; do not claim data was being destroyed.
- `crates/core/src/store/redb_store.rs:518-530` — `list_archived_older_than`
  reads each archive envelope and compares `archived_at` to the cutoff, so the
  grace value is the only lever.

---

## Overview

Step 4 is the one place amem destroys knowledge: an archived item is removed
outright once its grace period expires. The default is 14 days, which is short
for a system whose own rule (`docs/ops/KNOWLEDGE-PRESERVATION.md`) is that
knowledge is not lost.

Because `archive_grace_days` is already an option, this part is a **cron-body
change plus a verification that the value took effect** — not a code change. A
longer grace costs almost nothing: the whole store is ~9 MB and archived text is
KB per item.

**What this part deliberately does NOT do**: it does not build
condense-before-evict (a later spec: summaries written before deletion, with
mechanical faithfulness checks), does not delete anything, does not change the
archival threshold, and does not touch `pinned`.

**Why not 365 by default in code?** The default stays short so an operator who
does not opt in is not surprised by unbounded archive growth. The production cron
opts in explicitly. If you think the default should change, say so in the report
and do NOT change it here.

---

## Requirements

- **R1**: the nightly cron body carries `archive_grace_days` set to `365`.
- **R2**: the value is posted as a JSON **number** (`365`), not a string
  (`"365"`). A string fails to deserialize into `Option<f64>` and the run errors.
- **R3**: the code default at `crates/core/src/consolidate.rs:141` is **NOT
  changed** (it stays `14.0`); this part is opt-in at the caller.
- **R4**: a test proves the option is honoured end-to-end: with
  `archive_grace_days` set high, an item archived long ago is **not**
  hard-deleted; with the default, the same item **is**. (This is the
  behaviour-exercising criterion — a grep of the value proves nothing about
  whether Step 4 reads it.)
- **R5**: the report states the measured production state (hard-deleted count and
  the age of the newest item) so the claim "nothing has been destroyed yet" is
  evidence-backed rather than assumed.

### Non-Functional

- **N1**: no new dependency. **N2**: no LLM calls. **N3**: the suite and the
  baselines are unchanged.

---

## Architecture

```
deploy/cron/amem-consolidate-cron.sh
  OPTS='{"rescore_importance":true,"infer_types":true,"archive_grace_days":365}'
      |  POST /v1/memory/consolidate
         |
         v
  MCP/route input  archive_grace_days: Option<f64>      [already exists]
         |
         v
  ConsolidateOptions.archive_grace_days                  [already exists]
         |
         v
  Step 4: cutoff = now - 365d; hard-delete archived_at < cutoff
```

**Key decision — a long grace instead of removing the delete path.** Removing
Step 4 entirely would leave the archive unbounded with no reviewable path to
reclaim space, and no way to test the deletion logic at all. A 365-day grace
keeps the mechanism exercised (the test in R4 drives it) while making accidental
loss effectively impossible in the near term. The eventual condense-before-evict
pass replaces the delete with a summarise-then-delete, at which point the grace
can come back down.

---

## TDD Contract

| id | test | given | expects |
|----|------|-------|---------|
| R4 | `archive_grace_days_is_honoured` | an item archived with an old `archived_at`, consolidated twice: once with `archive_grace_days: 365.0`, once with the default | first: `memories_hard_deleted == 0`, item still present; second: `memories_hard_deleted == 1`, item gone |
| R3 | `the_default_grace_stays_short` | `ConsolidateOptions::default()` | `archive_grace_days == 14.0` |
| R2 | cron body parses as JSON | the `OPTS` line from the script | `json.loads` succeeds and `archive_grace_days` is an `int`/`float`, not a `str` |

**R4 is the acceptance test and it must exercise both branches** — a test with
only the "not deleted" side passes if Step 4 is deleted outright, which is the
over-application failure again. **R3 guards the other direction**: the default
must not be quietly raised, because that would change behaviour for every caller
that does not opt in.

Archiving an item with an old `archived_at` may require writing the archive entry
directly through the store helper rather than waiting 14 days — use whatever the
existing archive tests in `crates/core/tests/` already use; if none provides an
age-injection path, say so in the report instead of adding a production hook for
the test.

---

## Exit Criteria

All commands are run from `/projects/amem`.

- [ ] `cargo test --quiet --all-features -p agent-memory-core --test integration_consolidate archive_grace_days_is_honoured 2>&1 | grep -qE "^test result: ok\. [1-9]"` — R4 acceptance, both branches. **Adjust `--test <target>` to the file you actually added the test to**; a bare name filter selects no binary containing it and the non-vacuity guard then reports a false FAIL.
- [ ] `cargo test --quiet --all-features -p agent-memory-core --test integration_consolidate the_default_grace_stays_short 2>&1 | grep -qE "^test result: ok\. [1-9]"` — R3 (same `--test` target as above)
- [ ] `grep -q 'archive_grace_days' deploy/cron/amem-consolidate-cron.sh` — R1 body carries the key
- [ ] `python3 specs/checks/cron-opts-numeric.py deploy/cron/amem-consolidate-cron.sh` — R2 the cron's embedded `OPTS` parses as JSON **after unescaping** (the script stores shell-escaped JSON, `{\"key\":true}`) and `archive_grace_days` is a **number**, not a string. This was verified three ways: it exits 1 on today's script, exits 0 on the correctly-fixed line, and exits 1 when the value is `"365"`.
- [ ] `grep -q "archive_grace_days: 14.0" crates/core/src/consolidate.rs` — R3 default unchanged
- [ ] `cargo test --quiet --all-features 2>&1 | grep -cE "^test result: (ok|FAILED)" | awk '$1 >= 20 {exit 0} {exit 1}'`
- [ ] `cargo clippy --workspace --all-targets 2>&1 | grep -cE "^warning|^error" | awk '$1 <= 29 {exit 0} {exit 1}'`
- [ ] `cargo fmt --all -- --check 2>&1 | grep -c "^Diff in" | awk '$1 <= 169 {exit 0} {exit 1}'`
- [ ] `git diff --quiet -- specs/` — no spec edited (G1)

**Prose criteria** (SHARED §4): paste the raw failing output of
`archive_grace_days_is_honoured` with the option ignored (revert Step 4 to read
the default), then the passing run. Paste the measured production evidence for R5:
the `hard_deleted=` values from the summary log and the age of the newest item.

---

## Deployment note (orchestrator's step, not the worker's)

The cron body change must be installed on the host
(`~/.local/bin/amem-consolidate-cron.sh`) and the next run's summary line checked
for `hard_deleted=0` with the new grace in force. This criterion cannot pass
before deployment; the worker must not attempt it.

---

## Files to Modify

| File | Change |
|------|--------|
| `deploy/cron/amem-consolidate-cron.sh` | add `"archive_grace_days":365` to the default `OPTS` (R1/R2) |
| `crates/core/tests/` (existing archive test file, or a new one beside it) | the R4/R3 tests |

**Not modified**: `crates/core/src/consolidate.rs` (R3: the default stays),
`crates/mcp/src/tools.rs` (the option already exists), `crates/core/src/search.rs`,
`crates/core/src/memory.rs`, `specs/`, `HANDOFF.md`.
