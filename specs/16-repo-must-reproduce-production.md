# amem — spec-16: the repo must reproduce production (deploy drift)
#: depends=- status=done block=-

- **Project**: `/projects/amem`
- **Priority**: a routine deploy from this repo would silently **remove the entity-graph lane from production** — the deploy builds default features and the repo's unit omits the flag that production sets.
- **Status**: DONE — committed 20260928T033055Z · *(lifecycle: SPECIFIED → IN PROGRESS on dispatch → IMPLEMENTED — awaiting review → DONE after the orchestrator commits and updates HANDOFF.md)*
- **Source**: `opus-review` → `docs/04-development/2026-09-27-amem-whole-codebase-review-and-improvement-report.md` §F6, filed 2026-09-27
- **Depends-On**: none
- **Owner of judgement**: the orchestrator (this file). **Executor**: sonnet — implement §Requirements exactly, run every Exit Criterion, do **NOT** commit, do **NOT** edit this spec, do **NOT** deploy.
- **Read first, in this order**: the report §F6; `deploy/deploy-amem.sh`; `deploy/systemd/amem.service`; `docs/ops/DEPLOY-ENTITY-GRAPH-LANE-2026-09-27.md`

## Verified Premises

CONFIRMED by reading on 2026-09-27 (HEAD `ad54c97`):

- **CONFIRMED** `deploy/deploy-amem.sh:18` — `cargo build --release -p agent-memory-server --bin amem` with **no `--features`**, i.e. default features. Production `0.1.0+deb7dd4` was built by the orchestrator with `--features entity-graph,llm` (see `docs/ops/DEPLOY-ENTITY-GRAPH-LANE-2026-09-27.md`), so **the repo's deploy does not reproduce the running artifact**.
- **CONFIRMED** `deploy/systemd/amem.service` has **no** `AGENT_MEMORY_ENTITY_GRAPH` line, while the live unit on host has `Environment=AGENT_MEMORY_ENTITY_GRAPH=true` (verified on the host today; the change is recorded in the register as C117).
- **CONFIRMED** (report [V]) `HANDOFF.md:6-8` and `docs/INDEX.md:13` still describe the lane as OFF, contradicting the live service (`/v1/health` reports `flags.entity_graph_enabled: true`).
- **CONFIRMED** the hook fails open, so the only symptom of the lane disappearing after a deploy would be `graph=0e/0r` in `~/.hermes/state/amem-access.log` — no error, no alert.

## Overview

Two artefacts claim to describe production: the deploy script and the unit file. Both disagree with the running
service. The failure mode is silent by construction — a routine deploy would produce a binary without the lane,
`/v1/health` would report a *different* set of flags, and the only evidence would be a graph block of zero
entities in a log nobody reads. This spec makes the repo reproduce production, adds a guard that fails if it
stops doing so, and removes the doc contradictions that made the drift easy to miss. It changes no runtime
behaviour and performs no deploy.

## Requirements

### Functional

- **R1 (deploy builds what production runs)**: `deploy/deploy-amem.sh` builds with an explicit, named feature
  set — `FEATURES="${FEATURES:-entity-graph,llm}"` — and passes `--features "$FEATURES"` on the build line,
  keeping `--bin amem` (the C65 trap: the package name is not the binary name).
- **R2 (the unit matches the live unit)**: `deploy/systemd/amem.service` carries
  `Environment=AGENT_MEMORY_ENTITY_GRAPH=true` with a comment stating the measured verdict (+0.44 vs the +0.50
  bar), the kill switch, and the date it was enabled — matching the live unit. Where the repo intentionally
  differs from production, it must be **explicit and commented**, never silent.
- **R3 (no stale claims)**: `HANDOFF.md` and `docs/INDEX.md` state the current truth about the lane (enabled in
  production, with the verdict and the deploy record link). Neither may say the lane is OFF.
- **R4 (the drift guard)**: a new `specs/checks/16-deploy-reproduces-production.sh` that, **without deploying**,
  (a) parses the build line from `deploy/deploy-amem.sh` and fails unless it includes `--bin amem` and the
  feature set, (b) builds that exact command into a temp path, (c) runs the built binary's
  `entity-graph status --data-dir <a COPY of a store>` and requires it to be a recognised subcommand (proving
  the lane is compiled in), (d) compares the entity-graph setting in `deploy/systemd/amem.service` with the
  live unit when `ssh host` is available (skip with a clear message when it is not, never fail-open silently).

### Non-Functional

- **N1**: no production change: the worker must not deploy, restart, or write to the live store.
- **N2**: no new dependency; the guard is bash + the already-built binary.
- **N3**: gates stay at ZERO (`cargo xtask lint`/`fmt`/`test` unaffected; the repo's docs lint is out of scope).
- **N4**: `deploy-amem.sh`'s existing behaviour — clean-tree check, sha compare, rollback copy, restart,
  `/v1/health` verification — is preserved; the build line is the only change to it.

## Architecture

```
repo  deploy/deploy-amem.sh  ──build──► target/release/amem (--bin amem --features entity-graph,llm)
repo  deploy/systemd/amem.service ──install──► ~/.local/share/systemd/user/amem.service (same env)
        │
        └─ specs/checks/16-deploy-reproduces-production.sh
             ├─ parse the build line (must carry --bin amem + features)
             ├─ build it, then `amem entity-graph status --data-dir <COPY>` must be a real subcommand
             └─ diff the entity-graph env of the repo unit vs the live unit (skip loudly if unreachable)
```

**Key decision — make the feature set explicit and named, not "whatever the default is".** Rejected
alternative: building `--all-features` (drags in backends production does not use). Rejected alternative:
deploying from a separately maintained command outside the repo (that is what caused this drift).

**What this spec is not**: not a deploy, not a change to the lane's behaviour, not the freshness fix (Q5/P4).

## Files to modify

| File | Change |
|------|--------|
| `deploy/deploy-amem.sh` | named `FEATURES` default + `--features "$FEATURES"` on the build line (R1) |
| `deploy/systemd/amem.service` | the `AGENT_MEMORY_ENTITY_GRAPH=true` line with the explanatory comment (R2) |
| `HANDOFF.md`, `docs/INDEX.md` | remove the stale "lane is OFF" claims; state the current truth (R3) |
| `specs/checks/16-deploy-reproduces-production.sh` | **new**: the drift guard (R4) |

**Not modified**: anything under `crates/`, the timer units, the other deploy scripts, `docs/ops/*` (already
correct as of 2026-09-27), and the live host.

## TDD Contract

| id | test | given | expects |
|----|------|-------|---------|
| R4 | `specs/checks/16-deploy-reproduces-production.sh` case `build-line` | the repo at HEAD | exit 0 and prints the parsed build line containing `--bin amem --features entity-graph,llm` |
| R4-CONTROL | case `build-line` with the pre-change script (`git stash`) | the original build line | **non-zero exit** naming the missing `--features` — the guard must fail on the drift it exists to catch |
| R4 | case `lane-compiled-in` | a binary built by the parsed command | `entity-graph status` is recognised (not `unrecognized subcommand`) |
| R4 | case `unit-env` | the repo unit vs the live unit (or, if host is unreachable, the repo unit vs the value recorded in `docs/ops/DEPLOY-ENTITY-GRAPH-LANE-2026-09-27.md`) | the entity-graph settings agree, or the run reports SKIPPED with the reason (never a silent pass) |
| R1 | `grep -n 'features' deploy/deploy-amem.sh` | the changed script | shows the `--features "$FEATURES"` argument (structural guard, not the acceptance test) |

**R4's CONTROL case is the acceptance test.** A guard that passes on the *current* (broken) script is
worthless — the control must show it exiting non-zero before the change and zero after, at the same site.

**Where to revert to falsify:** revert the `--features` argument in `deploy-amem.sh` and watch case `build-line`
fail; revert the unit's env line and watch case `unit-env` fail.

## Exit Criteria

- [ ] `cd /projects/amem && bash specs/checks/16-deploy-reproduces-production.sh` — all cases pass (acceptance)
- [ ] `cd /projects/amem && grep -n -- '--features' deploy/deploy-amem.sh` — shows `--features "$FEATURES"` on the build line
- [ ] `cd /projects/amem && grep -c 'AGENT_MEMORY_ENTITY_GRAPH=true' deploy/systemd/amem.service` — prints `1`
- [ ] `cd /projects/amem && ! grep -qE 'entity-graph lane is OFF|ENTITY_GRAPH=false|the lane is disabled' HANDOFF.md docs/INDEX.md` — no stale "lane is OFF" claim survives (negative form: a bare `grep -c` prints 0 and exits 1 exactly when the fix worked, and a `\\|` in the pattern matched nothing at all)
- [ ] `cd /projects/amem && cargo xtask lint && cargo xtask fmt` — both `verdict OK` [guard]
- [ ] `cd /projects/amem && cargo build --release --bin amem --features entity-graph,llm` — builds [guard]
- [ ] `! git -C /projects/amem diff --name-only | grep -qE '^crates/'` — no Rust source touched (N1) [guard]

**Criterion repair (orchestrator, 2026-09-28).** Criterion 4 was a bare `grep -c`, which exits 1 when the count is 0 — i.e. it failed precisely when the fix was correct (and the pattern's `\\|` matched nothing anyway). It is now the negative form. This is the **third** instance of the same defect class in this batch (specs 14, 15, 16), so the class is now blocked at the gate: `check-spec.sh` lints a criterion containing `grep -c` or `wc -l` and the pre-dispatch gate refuses to dispatch while any lint is outstanding.

**Criterion rules:** the first backticked span is the command. Every criterion **fails on the pre-implementation
tree** (orchestrator verified: the `--features` grep prints nothing, the unit grep prints 0, the guard script
does not exist).

**Prose criteria:**

1. Paste the raw output of the guard run **before** your change (it must fail, naming the missing features) and
   **after** (it must pass) — this is the anti-vacuity evidence.
2. If `ssh host` is unavailable, say so explicitly and report which case was skipped and why.

## Gate, frozen in advance

| what is measured | corpus | threshold | decided before the run? | if it FAILS |
|---|---|---|---|---|
| the repo's own deploy path produces a binary with the lane | a temp build from the parsed command | `entity-graph` subcommand recognised | YES (2026-09-27) | the repo still cannot reproduce production — fix the parse/build, do not soften the guard |

## Guardrails

- **G1 — do NOT edit this spec.** If it is wrong, STOP and report.
- **G2 — do NOT commit; do NOT deploy; do NOT restart any service; do NOT touch the live store.**
- **G3 — do NOT weaken the guard to make it pass**; if the guard cannot express a check, say so and stop.
- **G4 — do NOT change the live unit** (the host already runs the flag; the repo is what is out of date).
- **G5 — report raw output, never summed totals.**
- **G6 — report a wrong premise rather than coding around it.**

### Error handling expectations

The guard must never pass by accident: an unreachable host, a missing binary or an unparsable build line means
**a reported failure or an explicit SKIP with the reason** — never a silent success.

## Rollback

`git checkout -- deploy/deploy-amem.sh deploy/systemd/amem.service HANDOFF.md docs/INDEX.md` and delete the
guard script. Nothing on the host was touched.

---

## Appendix — the finding as filed (from `/projects/amem/docs/04-development/2026-09-27-amem-whole-codebase-review-and-improvement-report.md`)

> **F6 | The repo cannot reproduce production, so a routine deploy would silently remove the graph context.**
> Production was built `--features entity-graph,llm`, but `deploy/deploy-amem.sh:18` builds default features. The
> live unit sets `AGENT_MEMORY_ENTITY_GRAPH=true`; the repo's `deploy/systemd/amem.service` does not.
> `HANDOFF.md:6-8` and `docs/INDEX.md:13` still say the lane is OFF. The hook fails open, so the only symptom of
> the lane disappearing would be `graph=0e/0r` in a log.

---

## REVIEW-EXTENSION — provenance, gate, and inherited rules

- **Owner of judgement**: the orchestrator (this file). **Executor**: sonnet.
- **Labelling rule**: CONFIRMED vs INFERRED on every premise.
- **Acceptance test + CONTROL**: the guard's control case (it must fail on the current script).
- **Falsify at the site the test reaches.**
- **Re-review**: resume Opus session `16274936-287a-4026-b676-77a409989daa` with `templates/re-review-brief.md`.
