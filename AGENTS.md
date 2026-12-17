# AGENTS.md — agent-memory (`amem`)

Instructions for agents working in this repository. Read `HANDOFF.md` first: it is the current
state and the ranked open work.

## Ground rules

- **Never act in the operator's name** and never use their accounts without an explicit request
  in the same conversation. Reading is not writing: consulting does not authorise publishing,
  sending, deleting, commenting or committing on their behalf.
- **Loosening a criterion is forbidden.** A check, criterion or gate that exists may not be made
  easier (no exception, no `grep -v`, no `|| true`, no demoted error, no raised threshold). Red
  has two exits: fix the code honestly, or leave it red and record the defect.
- **A check that passes while the live path is broken is worse than no check.** Inputs to a check
  come from the live path, not from a constant; controls are mandatory; a gate is only real once
  falsified.
- **Nothing is deleted, not even scratch.** Move things to a `_trash/` location instead of `rm`.
- **Commits read as a human engineer's**: never name an AI assistant or tool in a commit message,
  author name or email. Identity: `Marcelo Correa <mvcorrea@gmail.com>`.
- **English** in every artefact: docs, comments, identifiers, test names, script output, commits.

## The 450-line rule (hard)

No `.rs` file under `crates/` may exceed 450 physical lines. This is enforced by
`cargo xtask lint-files`: the baseline `docs/ops/LINE-LIMIT-BASELINE.tsv` is **empty**, so every
file over the limit is refused outright, and `--update-baseline` can only lower entries (never
raise or add). Split a file that grows by moving code into folder modules, `include!` parts
(`<stem>_parts/partNN.rs` ≤430 lines) or extracted helper functions — see the existing examples.
The workspace convention is one module per folder once a file approaches the limit.

## Test layout conventions

- Integration tests live in `crates/<crate>/tests/<name>/main.rs` plus `partN.rs`, each ≤450 lines,
  sharing helpers via `mod test_support` (`#[path = "../test_support.rs"]` when moved into a folder).
- Inline unit tests live in `<file>/tests/{mod.rs,partN.rs}` behind `#[cfg(test)] mod tests;`.
- Test names describe behaviour (`tree_digest_short_circuits_and_only_changed_states_are_written`),
  never review or task codes.
- `cargo xtask test` runs `--no-fail-fast` and refuses if any of four landmark binaries did not run
  (anti-vacuity: a suite that silently skipped its binaries is a green that certifies nothing).

## The gate — `cargo xtask gate`

A commit is refused unless the exact tree being committed has passed the gate (the pre-commit
hook compares the staged tree hash with `_tmp/autonomy/gate-pass.txt`).

```
cargo xtask gate                       # all checks below, in order
git add <the paths you are committing>
bash ~/.config/git/hooks/gate-pass.sh  # records the tree hash the hook checks
git commit
```

Tasks (details and the failure each was written for: `docs/ops/XTASK-AND-GATE.md`):

| task | what it enforces |
|---|---|
| `usage-check` | the task list in `xtask` matches its usage string and test expectations |
| `lint` | `cargo clippy --workspace --all-targets --all-features` with zero warnings, counted from JSON diagnostics |
| `fmt` | `cargo fmt --all --check` |
| `lint-files` | the 450-line per-file ratchet (baseline empty) |
| `deps-check` | workspace DAG: core ← mcp ← server (no upward dependency, dev included) |
| `doc-drift-check` | repo paths named in `HANDOFF.md` and relative markdown links resolve on disk |
| `features` | default features include `entity-graph`; the built binary contains the route strings (fails, never skips, when no binary is found) |
| `dead-code` | reachability audit with zero unexplained suspects |
| `falsify` | plants a defect per gate, requires the refusal to name the planted file, restores it byte for byte |
| `test` | workspace tests with `--no-fail-fast`, anti-vacuity landmarks, all feature combos |
| `canary` | the LIVE service answers (health, graph-context with entities, graph topics, no-token 401); only in `gate`, not `ci` |

Rules that make the gate worth having:

- **A gate is only real once falsified.** `cargo xtask falsify` must show each gate refusing a
  defect planted in a named file, restoring the file byte for byte and passing afterwards.
- **After editing `xtask/`, run it.** A task that no longer compiles is a gate outage and reads
  like the repo is broken; the last green predating the edit must not be trusted.
- Format single files with the workspace edition: `rustfmt --edition 2024 <file>`.

## Documentation rules

- `docs/INDEX.md` is the SSOT catalogue of every document; a new doc goes under `docs/ops/` (ops,
  registers, reviews, measurements) or `docs/04-development/` (analysis) and gets a row there.
- One fact lives in exactly one place; link, never restate.
- Say what is true now; mark dated material as dated. Retired designs are kept, labelled.
- `HANDOFF.md` stays short and current; history belongs in `docs/ops/HANDOFF-ARCHIVE-*.md`.
