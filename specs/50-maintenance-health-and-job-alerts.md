# amem — spec-50: a red scheduled job reaches a human — /v1/health maintenance block + OnFailure alert (B3)

#: depends=spec-39,spec-41,spec-47 status=done block=-

- **Project**: `/projects/amem`
- **Authored**: 2026-12-18 from the Opus production-readiness queue (B3: "red never reaches a
  human"; 49 nights of consolidate ERROR were visible only in a log file).

## Verified premises (2026-12-18)

- `/v1/health` reported `status: ok` while consolidation had failed every night since 2026-10-30
  and consolidate-health logged ERROR at 07:00 because the summary line was unreadable.
- The job units in `deploy/systemd/user/` had no `OnFailure=`; a failed job left no alert record.
- State files exist and carry a stable shape: `consolidation-summary.log` (ERROR / counters line),
  `no-loss-gate-summary.log` (`no-loss gate PASSED:` / `REGRESSION`), `backup.log`
  (`backup ok` / `verify ok` / `ERROR`, prune lines may follow), `consolidate-health.log`
  (`ok: validated=` / ERROR), `code-refresh.log` (`repo=... rc=0`, no timestamps).

## Requirements

- **R1 — maintenance block in `/v1/health`.** `routes::health_maintenance` reads the last entry of
  each job log under `AMEM_STATE_DIR` (default `$HOME/.local/state/amem`) and returns
  `{available, ok, state_dir, issues[], checks[]}` where each check has
  `{name, file, ok, stale, age_seconds, last_at, detail}`. Staleness limits: code_refresh 15 min,
  the daily jobs 26 h. `backup` scans back past trailing `pruned ...` lines; `code_refresh` reads
  the file mtime (its lines carry no timestamp) and is red on `rc=1`/`ERROR` in the last 50 lines.
  When the state dir is absent: `available=false, ok=true` (tests/fresh box stay green); when it
  exists, a missing log is an issue.
- **R2 — health status.** `/v1/health` gains the `maintenance` object and reports
  `status: "degraded"` iff `maintenance.available && !maintenance.ok` (still HTTP 200 — health has
  no error path). `ok` otherwise.
- **R3 — OnFailure wiring.** `deploy/systemd/user/amem-alert.service` (oneshot) appends a UTC
  timestamp, the failed-unit snapshot (`systemctl --user --failed`) to
  `%h/.local/state/amem/ALERTS.log`. `OnFailure=amem-alert.service` is declared by
  `amem-backup`, `amem-consolidate`, `amem-no-loss-gate`, `amem-consolidate-health` and
  `amem-metrics-append` services.
- **R4 — tests (7).** absent dir not available/not red; all good recent logs ok; a red
  consolidate line names `consolidate`; backup ok holds with prune lines after; an old good line is
  stale (code_refresh mtime aged 48 h); a missing no-loss log is an issue; code_refresh rc=1 red.
- **R5 — live verification.** After deploy + unit install: `/v1/health` on the host shows
  `maintenance` with the real current issues (consolidate 05:30 ERROR, consolidate_health 07:00
  ERROR) and `status: degraded`; `systemctl --user start amem-alert.service` appends an ALERT line
  to `ALERTS.log`; `systemctl --user show amem-consolidate.service -p OnFailure` shows the unit.

## Exit criteria

- [ ] `cargo test -p agent-memory-server --lib health_maintenance 2>&1 | grep -q 'test result: ok. 7 passed'`
- [ ] `cargo test -p agent-memory-server --test auth_matrix 2>&1 | grep -q 'test result: ok.'`
- [ ] live: `/v1/health` has `maintenance.ok == false` with the two named issues and `status: degraded`
- [ ] live: `ALERTS.log` gains a timestamped snapshot after starting `amem-alert.service`
- [ ] `cargo xtask gate` rc 0

## Guardrails

- The block never runs anything and never turns HTTP into an error; it reports data.
- No state file is modified by the service; the alert unit only appends.
- A healthy box (fresh state dir) stays `status: ok`; the gate's canary is unaffected.

## Files to Modify

- `crates/server/src/routes/{health.rs, health_maintenance.rs, mod.rs}`,
  `deploy/systemd/user/{amem-alert.service, amem-backup.service, amem-consolidate.service,
  amem-no-loss-gate.service, amem-consolidate-health.service, amem-metrics-append.service}`,
  `docs/ops/{QUEUE-MASTER.md, MCP.md}`, `HANDOFF.md`.

## Live verification 2026-12-18T18:20Z (deploy `0.1.0+8a42aaf`)

- Units installed (host copies backed up under `.bak-20261218T1818Z`): `systemctl --user show
  amem-consolidate.service -p OnFailure` / backup / no-loss-gate all report
  `OnFailure=amem-alert.service`; `amem-alert.service` started manually and appended a UTC
  snapshot of `systemctl --user --failed` to `~/.local/state/amem/ALERTS.log`.
- `GET /v1/health` on the host: `status: degraded`, `maintenance.available=true`, `ok=false`,
  issues naming `consolidate: last run failed — 2026-12-18T05:30:02Z ERROR: consolidate HTTP 000`
  and `consolidate_health` (07:00 ERROR, unreadable summary); checks report ages (consolidate
  46 064 s failed, no_loss_gate 1 045 s ok, backup 132 463 s stale, consolidate_health 40 652 s
  failed, code_refresh 56 s ok). The backup staleness is the honest state: the 17:29 manual verify
  printed to stdout because the binary only logs when `AMEM_BACKUP_LOG` is set — the unit now sets
  it explicitly (`Environment=AMEM_BACKUP_LOG=%h/.local/state/amem/backup.log`, same default the
  archived script had), so the 05:30 run will log and clear the check.
- The old 12-17 backup entry is what `backup: stale` reports; no check was adjusted.
