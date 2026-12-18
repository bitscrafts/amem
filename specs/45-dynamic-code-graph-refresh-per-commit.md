# amem — spec-45: the code graph follows every commit (dynamic refresh, per-repo path)

#: depends=spec-43 status=done block=-

- **Project**: `/projects/amem`
- **Authored**: 2026-12-18 from the operator's directives: «entende que o code.redb tem de ter
  dinamismo. tem de ser adaptado a cada commit!» / «o agente nao pode trabalhar com um grafo
  desatualizado!» / «com a possibilidade de passar um path para refazer apenas um projeto».

## Verified premises (2026-12-18)

- Nothing refreshed the code graph except a manual `amem index`: pi-improved's graph was rebuilt by
  hand today (869 own files) after being 3 644 clone rows; an agent asking `code_impact` between a
  commit and the next manual index reads stale symbols.
- The remote index path is incremental: the tree is walked and hashed locally and only changed
  files are parsed/POSTed (`collect_updates_with`); deletions propagate. On pi-improved's 869 own
  files a refresh costs milliseconds of parse plus one small POST.
- Repos are worked on from both the host (`mvcorrea`) and the Hermes container (root): a hook must
  find the binary in either environment and must never block a git command.

## Requirements

- **R1 — `amem job code-refresh`.** Args: `--url` (env AMEM_URL, default loopback), `--token` (env
  AGENT_MEMORY_TOKEN), `--path <dir>` repeatable, `--repo <name>` (only with a single path),
  `--config` (env AMEM_CONFIG), `--state-dir`. With `--path` only those repos are refreshed; with
  no `--path` every entry of `code.repos` in the config file is refreshed; neither -> exit 2 with a
  message. Token resolution: argument/env, then `AGENT_MEMORY_BEARER_TOKEN`, then
  `auth.bearer_token` of the config file, then `~/.hermes/amem-bearer`. One line per repo on stdout
  (`repo\t<name>\tpath=<p>\trc=<n>\telapsed_ms=<ms>`) and in `<state-dir>/code-refresh.log`;
  exit 0 all ok · 1 any failure · 2 setup error.
- **R2 — config registry.** `amem.json` accepts `code.repos = [{name, path}, …]` (unknown keys still
  refused); `amem config show` lists `code.repos`.
- **R3 — per-commit immediacy.** `deploy/code-hooks/amem-code-refresh-hook.sh` (detached,
  fail-open, `flock -n` per repo, finds `amem` via PATH / `~/.local/bin` / shared target) and
  `scripts/install-code-hooks.sh <repo>… [--force]` install it as `post-commit`, `post-merge` and
  `post-checkout`, refusing to overwrite a foreign hook unless `--force` (backs it up).
- **R4 — never stale backstop.** `deploy/systemd/user/amem-code-refresh.{service,timer}` runs
  `amem job code-refresh` every 2 minutes (`OnBootSec=1min`, `OnUnitActiveSec=2min`,
  `Persistent=true`), so a missed hook is repaired within two minutes.
- **R5 — tests.** `job::code_refresh` unit tests: single `--path` derives the directory name and
  refreshes only that repo; `--repo` overrides the name and is refused with several paths; no paths
  uses the registry and an empty registry is refused; token preference argument > config; config
  parsing accepts `code.repos` and refuses an unknown key inside it.
- **R6 — deployment.** Timer + service installed on the host, `code.repos` added to
  `/home/mvcorrea/.config/amem/amem.json` for the four indexed repos (pi-improved, amem, orki-ng,
  laya-rs; host paths under `/podman/_projects`), hooks installed in pi-improved and amem; a
  refresh run with `--path /podman/_projects/pi-improved` proves the job works live.

## Exit criteria

- [ ] `cargo test -p agent-memory-server --lib job::code_refresh 2>&1 | grep -q 'test result: ok. 4 passed'`
- [ ] `grep -q 'CodeRefresh' crates/server/src/job/mod.rs && grep -q 'code.repos' crates/server/src/config_file.rs`
- [ ] `bash -n scripts/install-code-hooks.sh && bash -n deploy/code-hooks/amem-code-refresh-hook.sh`
- [ ] `cargo xtask gate` rc 0
- [ ] on the host: `systemctl --user list-timers amem-code-refresh.timer` active; a `--path` run logs `rc=0`

## Guardrails

- Fail-open everywhere: a hook never fails a commit and never prints to the terminal; the timer job
  exits 1 on failure so systemd records it but it does not touch the store.
- The graph stays in the main store for now; moving the code tables to their own `code.redb`
  (DEF-067, spec-46) is the next phase and reuses this job unchanged.
- No hardcoded paths in the binary: the repo list is configuration (`code.repos`) and `--path` is
  explicit; the hook only carries the two documented binary locations as fallbacks.

## Files to Modify

- `crates/server/src/job/{mod.rs, code_refresh.rs, code_refresh_tests.rs, dispatch.rs}`,
  `crates/server/src/config_file.rs`, `crates/server/src/config_file_parts/show.rs`,
  `crates/server/src/main.rs`, `deploy/code-hooks/amem-code-refresh-hook.sh`,
  `scripts/install-code-hooks.sh`, `deploy/systemd/user/amem-code-refresh.{service,timer}`,
  `docs/ops/MCP.md`, `docs/ops/QUEUE-MASTER.md`, `HANDOFF.md`.

## Live verification 2026-12-18T16:29Z (deploy `0.1.0+b59a147`)

- Host: `amem.json` gained `code.repos` (pi-improved, amem, orki-ng, laya-rs; backup
  `amem.json.bak-20261218T162945Z`, mode 0600); `amem config show` prints the row;
  `amem-code-refresh.timer` enabled, first run 16:29:49 refreshed all four:
  `amem rc=0 1080ms · orki-ng rc=0 143ms · laya-rs rc=0 54ms · pi-improved rc=0 175ms`
  (`remote-digest-hit`, 0 files changed); journal `Finished amem-code-refresh.service`.
- `amem job code-refresh --path /podman/_projects/pi-improved`: `rc=0 elapsed_ms=175`.
- Hooks installed (post-commit/post-merge/post-checkout) in the four repos; running the hook
  from the host (`16:30`, `167ms`) and from the Hermes container (`16:31`, `184ms`, binary via
  `/projects/_cache/targets/release/amem`, token via `~/.hermes/amem-bearer`) each logged
  `repo=pi-improved rc=0` in `code-refresh-hook.log` — the graph follows a commit in both
  environments, with the 2-minute timer as backstop.
