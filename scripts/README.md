# scripts/ — repository scripts

The **active** scripts live at the top of `scripts/`; one-shot measurements and superseded tools
live in `scripts/archive/` with a `HISTORICAL` banner and this table says why. Anything that is
a recurring operation belongs in `deploy/` (systemd units, cron scripts, Hermes hooks) or in
`cargo xtask` — not here.

## Active

| script | what it does | usage |
|---|---|---|
| [`deploy-amem.sh`](deploy-amem.sh) | Deploy the release binary to a host: build (`cargo build --release -p agent-memory-server`), verify the binary contains the graph routes, back up the live binary (`amem.bak-<UTC>`), `scp` to `.new` and `mv` atomically into `~/.local/bin/amem`, `systemctl --user restart amem`, then verify `/v1/health` (graph serving, vector phase) and the graph navigation surface. | `AMEM_HOST=user@host scripts/deploy-amem.sh [--dry-run]` — `AMEM_HOST` is required (no host is hard-coded); `AMEM_REPO`, `AMEM_REMOTE_HOME` optional. See `docs/ops/CI-CD.md` §3, `docs/ops/INSTALL-AND-SYSTEMD.md` §2. |

`deploy-amem.sh` exits 0 only when every verification passed (health, `entity_graph_serving`,
`vector_index.phase`, graph topics, no-token request returns 401); otherwise it refuses loudly.
`--dry-run` does everything except the swap, restart and live checks.

The live canary also exists in the binary as `amem job canary` (for hosts without the deploy
scripts); `deploy/canary.sh` remains the deploy-time probe.

## Archive (`scripts/archive/`)

| script | why archived |
|---|---|
| [`archive/consolidate-health.sh`](archive/consolidate-health.sh) | replaced by the binary subcommand `amem job consolidate-health`; the timer runs `amem-consolidate-health.service` |
| [`archive/consolidate-health-selfcheck.sh`](archive/consolidate-health-selfcheck.sh) | self-check of the retired shell script; the Rust job has its own tests |
| [`archive/amem-consolidate-cron.sh`](archive/amem-consolidate-cron.sh) | replaced by the binary subcommand `amem job consolidate`; the timer runs `amem-consolidate.service` |
| [`archive/deploy-amem-heal.sh`](archive/deploy-amem-heal.sh) | superseded by `deploy-amem.sh`, which performs the full deploy + verification |
| [`archive/f15-callers-recall.py`](archive/f15-callers-recall.py) | one-shot F15 callers-recall measurement (2026-12-15); result in `docs/ops/F15-CODE-GRAPH-RECONCILIATION-2026-12-15.md` |
| [`archive/ops017-write-probe.py`](archive/ops017-write-probe.py) | one-shot OPS-017 write-path measurement (2026-12-16); result in `docs/ops/OPS-017-WRITE-PATH-2026-12-16.md` |

Archived scripts carry a `# HISTORICAL — …` banner after the shebang. They are kept for
provenance and reproducibility of a recorded number, never as part of the operational toolchain.
Do not call them from gates, units or hooks.

## Not here (where the rest lives)

- **Task runner / gate**: `xtask/` (`cargo xtask …`) — see `docs/ops/XTASK-AND-GATE.md`.
- **Scheduled jobs and units**: `deploy/cron/`, `deploy/systemd/`, `deploy/systemd/user/`.
- **Operations scripts** (canary, consolidation health, no-loss gate, backup, metrics,
  reachability audit): `deploy/` — documented in `docs/ops/INSTALL-AND-SYSTEMD.md` and
  `docs/ops/OBSERVABILITY.md`; retired metrics scripts keep the `.retired-<timestamp>` suffix.
- **Hermes hooks**: `deploy/hermes/` (versioned copies) — documented in `docs/ops/HOOKS.md`.
- **Container build**: `Containerfile`, `docker-compose.yml`, `.dockerignore` at the repo root.

## Adding a script

1. Put recurring operations under `deploy/` or as an `xtask` task when they are checks; only
   repo-level dev tooling (deploy, code-graph queries) belongs at the top of `scripts/`.
2. Add a row to the table above (active or archive) in the same commit.
3. Mark a script as archived with the `HISTORICAL` banner and move it with `git mv` into
   `scripts/archive/` — never leave a dead script at the top level.
