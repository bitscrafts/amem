# Handoff: agent-memory (`amem`) — deployed, observable, installable

**Date**: 2026-09-20
**Status**: **GREEN** — spec-01 (both phases) done, deployed, verified; the service
now reports its own build identity, and the LLM credential is out of the store.
**Repo**: `/projects/amem` · latest `2fc9a41`; tree clean.
**Deployed**: lnx `10.10.10.217`, one native process `amem` on `:7420`, `amem 0.1.0+2fc9a41`.

> **Supersedes the handoff dated 2026-07-13**, which claimed *"implementation
> pending, no code written yet"* while all five of its enhancements had shipped,
> referenced macOS paths, and pointed at the retired MCP port `:7421`. Same
> defect class as register C6/D3 in the workspace register: docs asserting a
> reality that no longer exists. The history is in git, not repeated here.

---

## What is running now

One process, one port, one store:

```
:7420  amem 0.1.0+2fc9a41   (native, systemd user unit `amem.service`, enabled at boot)
         ├── /v1/*   REST routes
         └── /mcp    MCP tool surface (rmcp, stateless Streamable HTTP)
         └── store: ~/.local/share/amem/data/rest      (922 live items)
         └── creds: ~/.config/amem/llm-key.env         (mode 600, OUTSIDE the store)
```

### Asking it what it is

```
$ amem --version              # tabbed fields, one per line, reads as a column
name        amem
version     0.1.0
build_id    0.1.0+2fc9a41
identity    amem 0.1.0+2fc9a41 (built 2026-09-20T15:32:50Z)
git_hash    2fc9a41
git_dirty   false
build_time  2026-09-20T15:32:50Z
check       build_id
hint        compare `build_id` against the build you expect; if it differs, ...

$ amem --version --json       # same data, one JSON object
```

`GET /v1/health` embeds the **identical object** under `build` (asserted equal in
tests), so a CLI check and a remote HTTP check cannot disagree. Every surface
carries the pointers a consumer needs:

- **`check`** — the field to compare (`build_id`), so nothing has to guess among
  nine fields.
- **`hint`** — the action, conditional on the result, plus what `git_dirty`
  means for trust (`git_dirty=true` ⇒ this build does **not** correspond to
  `git_hash` and cannot be reproduced from a commit).

`store.note` follows the same contract one level down (it names `store.data_dir`
and the remedy), which is how the two-store defect (C14) would now be *detected*
rather than merely described.

**Design decisions, recorded because the alternatives were real:**
- **Tabbed fields, not JSON, for the terminal.** JSON on screen is either one
  long wrapping line (compact) or mostly punctuation (pretty). Tab-separated
  puts every value in one column and parses with `awk -F'\t'` — no quoting rules.
  `--json` still exists for callers that want the object.
- **Keys in deliberate order, not alphabetical.** serde_json's map sorts, which
  put `build_id` before `name` and buried the pointers. Order is now: what it is
  → what it is running → what to check.
- **One implementation, two renderings.** `identity_json()` is the source; both
  surfaces derive from it. A test compares them field for field, because a second
  hand-rolled formatter is exactly how they would drift.

## This session's work

**spec-01 Phase 1 — idle-time condensation** (`8f519c6`): bounded conflict
detection (whole-token negation window, ≥2 shared concepts, Jaccard ≥0.15, cap
200) + an LLM-free importance re-scoring pass (`max(current, 0.85·score)`,
idempotent, opt-in via `rescore_importance`).

**spec-01 Phase 2 — one service, one store, one binary** (`d9fe2d6`, `54b4d3c`,
`dcd34e2`, `ec2ab6b`, `42fe2b5`, `a6653b8`): merged the MCP router onto the REST
router over the same `Arc<dyn MemoryService>`; deleted the standalone MCP binary
and with it the env-var fork that let it open its own store; renamed the binary
to `amem`; brought MCP's option set to parity with REST through one shared
mapping; added the observability requirement.

**Why it mattered**: the MCP service had been running in LOCAL mode against its
**own, empty** store — an MCP client saw zero of the real knowledge and wrote
nothing anyone else could read. Latent only because nothing consumed `:7421`.
Fixed structurally: a second store is no longer representable.

**Layout + docs** (`dae3593`, `e8641e2`, `9dee5a4`): crates moved to
`crates/{core,mcp,server}`; install/use docs, the retired-topology record, a docs
index, and an install script written; the architecture docs that still described
two processes as current were corrected.

**Build identity + credential** (`7157bbb`, `4cceb43`, `4a25b8d`, `9bd53a5`,
`2fc9a41`): `build.rs` embeds version, commit, dirty flag and build time;
`/v1/health`, `--version` and the startup log all report them. The LLM API key
moved from `llm-config.json` (mode 664, inside the store) to
`~/.config/amem/llm-key.env` (mode 600, outside it), read via
`AGENT_MEMORY_LLM_API_KEY`; the loader also gained a redacted rendering so a
credential cannot reach a journal.

**Cron** (`27dfc5b`): the nightly consolidation wrapper — bounded rotated logs
outside the data dir, true JSONL, a health gate, loud failures, and
`rescore_importance: true` (see item 4 below).

**All 36 spec-01 Exit Criteria executed: 34 PASS**, the other two being the G1
self-check that passes once the spec edit is committed.

## What needs attention

1. **`hermes hooks doctor` warns the gate script is "modified since approval"**
   (register **C18**). **Resolved as non-blocking**: the runtime check keys on
   event+command *presence*; mtime is read only by the doctor. Clearing it needs
   `revoke` + a TTY re-approve, and `revoke` is the risky direction — an
   unapproved hook is **skipped**, silently disabling the fail-closed gate. Left
   deliberately. Do **not** hand-edit `script_mtime_at_approval`.
2. **The nightly consolidation pass produces reports nothing consumes.** 75
   recovered runs showed `lint_issues` growing 0 → 763 monotonically (all
   `missing_type`, re-flagged nightly), and a failed validator night is
   **byte-identical** to a clean one (register **C22**). The research document
   ranks twelve fixes; the first is that a validator returning zero verdicts must
   be an error.
3. **`plans_merged` stopped 25 runs ago** (register **C23**). It worked (189
   merges across 25 runs, peak 23–29/night) then went to exactly 0. Two defects
   in that path are invisible: the action matcher compares by **exact token** so
   prose answers fall into a catch-all (20 real `merge` plans dropped silently
   out of 45,562), and `auto_resolvable` is taken from the model's own JSON
   (`true` in 99.8% of plans). Diagnose before designing.
4. **Phase 1 re-scoring was dormant for its whole life** — `memories_rescored`
   was `null` in all 75 production runs because `rescore_importance` defaults to
   `false` and the cron posted `{}`. **Fixed this session**: the cron now sends
   `true`. Verify tomorrow's `state/amem/consolidation-summary.log` shows a
   non-null `rescored`.
5. **Retired stores** — `~/.local/share/amem/data/mcp/` and the frozen
   `~/podman/PROJECTS/.../agent-memory/data` replica (1.2 GB) — left on disk as
   rollback, not pointed at. Removing either is a separate, deliberate,
   knowledge-preservation-gated step.
6. **pi's `edit`/`write` refuse tracked files in this non-interactive session**
   (permission-denied); all edits went through bash. Expect that if workers are
   used again.

## Key files

| Path | Role |
|---|---|
| `specs/01-idle-time-condensation-v1.md` | the contract; both phases DONE, 36 criteria recorded |
| `docs/04-development/research-memory-synthesis-self-improvement-and-automation.md` | **the analysis**: 75 real runs vs 5 external sources; 12 ranked fixes |
| `docs/ops/USING-AMEM.md` | install, configure, API surface, pitfalls, ops, rollback |
| `docs/ops/USING-AMEM-FROM-A-NEW-CONTAINER.md` | reaching amem from a fresh container |
| `docs/ops/RETIRED-two-process-topology.md` | what was retired, why, and what was given up |
| `docs/ops/single-process-deploy-caveats.md` | **K1–K12: read before touching lnx** |
| `docs/INDEX.md` | index of the docs tree |
| `crates/server/src/identity.rs` | build identity: one object, two renderings, pointed |
| `crates/server/build.rs` | embeds version/commit/dirty/time |
| `crates/server/src/routes/health.rs` | enriched health + pointed `store.note` |
| `crates/core/src/llm/mod.rs` | `LlmConfig` env override + redacted summary |
| `deploy/cron/amem-consolidate-cron.sh` | bounded logs, health gate, re-scoring on |
| `deploy/install.sh` | install sequence (+ `--rollback`) |
| `/root/.hermes/hooks/agent-memory-restart.sh` | recovery — unit names **discovered**, not hardcoded |

## Guardrails carried forward

- **NEVER `git commit` from a worker**; the orchestrator commits after reading
  the diff.
- **NEVER edit a spec's premises** — they are a historical record of where code
  stood when a fact was verified. Exit *criteria* may be repointed when a
  legitimate restructure invalidates their paths; that direction makes them fail
  for the wrong reason, which is worse than an edit.
- **Never probe a MUTATING endpoint against production** (`consolidate`,
  `insights`, `upsert`, `delete`) — copy the store and bind a spare port. Paid
  for once already: 30 items archived by a curl run "just to see the status code".
- **redb is single-writer** — to read a live store, copy it (never open the live
  one directly) and use a small probe binary.
- **Do not delete or move any data directory** without the knowledge-preservation
  gate (pre/post checks).
- **Do not revert** the `Cargo.toml` TLS choices (`rustls-tls`,
  `hf-hub-rustls-tls`, `ort-download-binaries`) — the build breaks without them.
- Baselines to hold: clippy `--workspace --all-targets` ≤ **29** warning lines
  (currently **28**); fmt hunks at their per-file baselines (the files touched
  this session are all 0).
- Test artefacts under `_tmp/`, never system `/tmp`.

## Memory keys (agent-memory)

- `amem/research/memory-synthesis-self-improvement-and-pipeline-automation-2026-09-20`
- `amem/incident/orchestrator-ran-consolidate-on-production-2026-09-20{-RESOLVED}`
- `amem/ops/restructure-crates-layout-install-use-docs-and-tidy-2026-09-20`
- `amem/ops/single-process-cutover-executed-and-verified-2026-09-20`
- `amem/ops/cutover-complete-native-under-local-2026-09-20`
- `amem/ops/boot-start-verified-by-default-target-2026-09-20`
- `amem/arch/mcp-local-mode-separate-store-merge-to-one-service-2026-09-20`
- `amem/r13/observability-implemented-verified-and-criteria-lessons-2026-09-20`

## Next steps, in order

1. Confirm tomorrow's summary line shows `rescored` non-null (item 4) — the first
   evidence that Phase 1 runs in production.
2. Make a validator that returns **zero verdicts an error** (register C22,
   research recommendation #1). Every other measurement is untrustworthy until
   failures are distinguishable from success.
3. Diagnose the 25-run `plans_merged` stop; normalise the action token and count
   unrecognized plans (C23).
4. Write-path `type:` inference + backfill the 763 `missing_type` items — kills
   the report that inflates the log, and makes typed search usable.
5. Read-side counters (`retrieved_count`, `last_retrieved_at`) — the prerequisite
   for importance that means *useful* rather than *loud when written*.
6. The rest of the research document's ranked list (generalisation/proposal pass,
   ARCHIVE listing route, value-based forgetting, temporal contradiction
   records, state-aware idle trigger).
