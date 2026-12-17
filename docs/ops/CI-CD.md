# CI/CD — how the tree is verified and delivered

The repository's own gate is the single authority for CI. Hosted CI (GitHub Actions) runs the
**same** `cargo xtask` tasks that a developer runs locally; there is no second implementation of
the checks. Delivery is a manual, explicitly confirmed workflow that is disabled until the
owner configures secrets.

## 1. What runs where

| stage | where | command | needs a live service? |
|---|---|---|---|
| pre-commit | local dev machine | `cargo xtask gate` then `bash ~/.config/git/hooks/gate-pass.sh` + `git commit` | yes (`canary` checks the live build == HEAD) |
| repo-side gate | local / CI | `cargo xtask ci` — usage-check, lint, fmt, lint-files, deps-check, doc-drift-check, features, dead-code, test | **no** |
| falsification | local / CI | `cargo xtask falsify` — plants one defect per gate, requires the refusal to name the file, restores byte for byte | no |
| CI (GitHub Actions) | `.github/workflows/ci.yml` on push/PR | `cargo build -p agent-memory-server` then `cargo xtask ci` then `cargo xtask falsify` then `git diff --exit-code` | no |
| CD (GitHub Actions, manual) | `.github/workflows/deploy.yml` (`workflow_dispatch`, `confirm=DEPLOY`) | `cargo xtask ci` then `scripts/deploy-amem.sh` | deploys to the host |
| deploy (manual) | dev machine | `scripts/deploy-amem.sh` | host reachable over ssh |

CI deliberately never runs `canary`: it asserts the deployed binary matches HEAD and that the
graph lane answers on the live store, which is true only on the deployed host.

## 2. CI details (`.github/workflows/ci.yml`)

- Runs on `ubuntu-latest`, stable Rust toolchain with `rustfmt` + `clippy`, cargo build cache
  (`Swatinem/rust-cache`).
- The runner frees preinstalled SDKs (`/usr/share/dotnet`, `/usr/local/lib/android`, `/opt/ghc`,
  `/usr/local/share/boost`, CodeQL) before building: the `ubuntu-latest` image has ~14 GB free
  and the all-features build (clippy + default tests + all-features tests + 9 feature combos +
  the binary) ran the runner out of disk (`No space left on device`, measured on the first
  public run). If a future step grows the build, raise the free space or split the jobs.
- The workflow first builds the server binary (`cargo build -p agent-memory-server`) because the
  `features` task inspects the built binary's route strings; on a fresh checkout no binary exists
  yet and `features` correctly refuses (it never skips).
- `cargo xtask ci` covers: the task-table `usage-check`, `clippy` (zero warnings, counted from
  JSON diagnostics), `fmt --check`, the 450-line ratchet (`lint-files`; baseline must be empty),
  the crate dependency DAG (`deps-check`: core ← mcp ← server), `doc-drift-check` (HANDOFF paths
  + every relative markdown link), the `features` check (default build carries `entity-graph`
  and the binary contains the graph routes), the AST `dead-code` audit, and `test` with
  `--no-fail-fast`, the anti-vacuity landmarks and both the default and `--all-features` test
  runs.
- `cargo xtask falsify` proves the gates can still go red (it plants a defect into
  `crates/core/tests/integration_eval_harness.rs`, a manifest, source files and HANDOFF.md,
  restores each byte for byte, and fails if the tree is not clean).
- `git diff --exit-code` after the run guarantees the tree is left untouched.

What CI does **not** do: it does not publish, release, deploy, tag, touch any host or use any
secret (the `ci` workflow has `permissions: contents: read` and no secrets).

Notes for the `--all-features` run: the `fastembed-onnx` feature downloads the ONNX model
(~86 MB) on first use into `FASTEMBED_CACHE_DIR`; the runner has network access. The 86 MB blob
is intentionally **not** in the repository (`.fastembed_cache/` is gitignored and untracked).

## 3. CD (`.github/workflows/deploy.yml`, disabled until configured)

The deploy workflow is manual (`workflow_dispatch` with an input that must equal `DEPLOY`), uses
the `production` environment (GitHub environments can require reviewers) and the following
repository secrets:

| secret | meaning |
|---|---|
| `AMEM_HOST` | `user@host` reachable over ssh |
| `AMEM_SSH_KEY` | private key authorised on that host (deploy user, not root) |
| `AMEM_BEARER` | the service bearer token, for the post-restart health/graph verification |

It runs the repo-side gate first, then `scripts/deploy-amem.sh`, which: builds the release binary
and verifies the graph route strings are present, copies it to `<remote>/.new` and `mv`s it
atomically over `~/.local/bin/amem` (keeping the previous binary as `amem.bak-<timestamp>`),
restarts the user unit (`systemctl --user restart amem`), and verifies `GET /v1/health`
(shape, graph serving, vector phase) and the graph navigation surface, failing loudly on any
check. **Leave the workflow disabled until the owner creates the secrets and the environment**;
the manual path (`scripts/deploy-amem.sh` from the dev machine) is the current one.

## 4. Release / versioning

- The build identity is embedded and visible: `amem --version` and `GET /v1/health` report
  version + commit + dirty flag (for example `0.1.0+14bbb99`, `git_dirty=false`). The gate's
  `canary` task compares the live build id with HEAD.
- No Git tags or release artefacts exist yet. When the repository is published, the first
  release should be a signed tag `v0.1.0` on a gated commit, with release notes summarising the
  register (the `docs/ops/PRODUCTION-READY-ROADMAP-2026-12-16.md` work packages that are closed).
- Never deploy a commit that has not passed `cargo xtask gate` on that exact tree; never tag a
  commit whose tree is dirty.

## 5. Operational checklist for a deploy

1. `cargo xtask gate` green on the commit to deploy; tree clean (`git status`).
2. `scripts/deploy-amem.sh` (manual or the confirmed workflow).
3. Confirm `GET /v1/health`: `status ok`, expected `build_id`, `git_dirty=false`,
   `entity_graph_serving=true`, `vector_index.phase` ready/loading as expected.
4. No-token request returns 401; with token the graph surfaces answer.
5. `journalctl --user -u amem` shows the startup lines (`index rebuild: done — semantic search
   is available` from cache) and no errors.
6. Watch the next nightly window (05:00–08:05 UTC timers, see `INSTALL-AND-SYSTEMD.md`) — see
   DEF-038 for the open consolidation failure.
