# xtask and the gate

`xtask` (directory `xtask/`, a standalone package outside the workspace so `cargo metadata`
keeps exactly one binary target, `amem`) is the single authority for "is this tree good".
Run it as `cargo xtask <task>`.

## Tasks

| task | what it checks | how a failure reads |
|---|---|---|
| `usage-check` | the task table in `xtask/src/main.rs` matches the usage text and the unit test | mismatch between listed tasks and dispatch |
| `lint` | `cargo clippy --workspace --all-targets --all-features`, findings counted from `--message-format=json` (never from text shape) | every clippy warning, zero tolerated |
| `fmt` | `cargo fmt --all --check` | unformatted tree |
| `lint-files` | 450 physical lines per `.rs` file under `crates/`; baseline `docs/ops/LINE-LIMIT-BASELINE.tsv` (empty); `--update-baseline` refuses any raise; `--report` prints effective lines (non-blank, non-comment, `#[cfg(test)]` bodies excluded) | `path: N lines, over the 450-line limit and not in the baseline` |
| `deps-check` | workspace DAG: `agent-memory-core` ← `agent-memory-mcp` ← `agent-memory-server`; upward dependency (normal or dev) refused; unreadable manifest is a finding, never a silent pass | `crates/<dir>/Cargo.toml: <crate> depends on <crate> — upward dependency` |
| `doc-drift-check` | every backticked repo-relative path in `HANDOFF.md` exists; every relative markdown link in tracked `.md` files resolves | `HANDOFF.md names <path>, which does not exist on disk` / broken link |
| `features` | `entity-graph` is in default features and the built binary contains the graph route strings; fails when no binary is found | a binary built without the graph (this happened for 40 days) |
| `dead-code` | reachability audit (`xtask/src/dead_code.rs`): every `pub fn` has a caller or an explicit allow; scratch `/_tmp/` paths skipped | `BLOCKED suspect=<n>` |
| `test` | `cargo test --workspace` and `--all-features` with `--no-fail-fast`; anti-vacuity requires four landmark markers (`entity_reader::tests::`, `tests/need015_tools.rs`, `tests/integration_concept_graph_flag.rs`, `tests/integration_lease_and_backup.rs`) | `verdict BLOCKED reason=anti-vacuity` |
| `canary` | the live service: health, graph-context with entities, graph topics, 401 without token | live deployment missing or behind |
| `falsify` | plants one defect per gate, requires the refusal to name the planted file, restores it byte for byte, asserts green after | `<gate> unproven` |
| `ci` | repo-side aggregate: usage-check, lint, fmt, lint-files, deps-check, doc-drift-check, features, dead-code, test | no live service needed |
| `gate` | `ci` plus `falsify` and `canary` — the authority for commits | `RUN OUTCOME: task=gate verdict=BLOCKED (...)` |

`test_task.rs` requires the four landmark markers listed above; a run that does not reach them
is refused as anti-vacuity.


`canary` reads `AMEM_URL` (default `http://127.0.0.1:7420`), `AMEM_TOPIC` (default `workspace`) and the
bearer token from `AGENT_MEMORY_BEARER_TOKEN` or `AGENT_MEMORY_TOKEN_FILE` (default
`~/.hermes/amem-bearer`). No host is hard-coded; on a deployment where the service is not on
loopback, pass `AMEM_URL` to the gate.

## Why these rules exist

- **A gate is only real once falsified.** `cargo xtask falsify` proves each gate refuses a
  planted defect and names the planted file (a pre-existing finding elsewhere must not be
  mistaken for proof). It found a vacuous `deps-check` that silently skipped an unreadable
  manifest; the check was fixed to report unreadable manifests as violations.
- **A check that passes while the live path is broken is worse than no check.** Anti-vacuity
  refuses a test run that did not reach its landmarks; `features` fails (never skips) when no
  binary is found; `--no-fail-fast` keeps later binaries reporting after an earlier failure.
- **The 450-line rule is absolute now.** The baseline lists zero files, so any file over 450
  lines is refused; the baseline's `--update-baseline` only ever shrinks. Files were split into
  `include!` parts, folder modules, and extracted helper functions to empty the baseline.
- **After editing `xtask/`, run it.** A task that no longer compiles is a gate outage that reads
  like a broken repo.
