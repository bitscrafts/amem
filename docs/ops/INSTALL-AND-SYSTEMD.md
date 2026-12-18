# Install, systemd units, timers and state (operations reference)

How `amem` is built, installed, started at boot, scheduled, verified and rolled back. This is the
practical companion to [`USING-AMEM.md`](USING-AMEM.md) (day-to-day use) and
[`SINGLE-PROCESS-TOPOLOGY.md`](SINGLE-PROCESS-TOPOLOGY.md) (why one process).

## 1. What is installed where

| item | path | notes |
|---|---|---|
| binary | `~/.local/bin/amem` | installed only here (never `/usr/local/bin`) |
| service unit | `~/.local/share/systemd/user/amem.service` | **not** `~/.config/systemd/user/` — user unit search order makes `~/.local/share/systemd/user` win over the container/quadlet shadows (see `deploy/systemd/README.md`) |
| job template | `~/.local/share/systemd/user/amem-job@.service` | oneshot, runs `~/.local/bin/%i` |
| timers | `~/.local/share/systemd/user/amem-*.timer` | schedule table in §4 |
| data store | `~/.local/share/amem/data/rest` | redb + fulltext + `hnsw-cache/` + concept graph |
| model cache | `~/.local/share/amem/data/models` | `FASTEMBED_CACHE_DIR` |
| state/logs | `~/.local/state/amem/` | consolidate/backup/metrics/no-loss logs (never inside the data dir) |
| secrets | `~/.config/amem/bearer.env`, `~/.config/amem/llm-key.env` | mode 0600; loaded as `EnvironmentFile` |
| scripts | `~/.local/bin/amem-backup.sh`, `no-loss-gate.sh`, `consolidate-health.sh` (scheduled scripts; consolidation and metrics are binary subcommands) | installed copies of `deploy/`; the retired consolidation script is archived in `scripts/archive/` |

Unit files are versioned in `deploy/systemd/` (`amem.service`, `user/amem-job@.service`,
`user/*.timer`, `user/amem-metrics-append.service`); the live copies are the authority.

## 2. Build and deploy

```bash
# on the dev machine (release binary is built there, not on the host)
cargo build --release -p agent-memory-server
AMEM_HOST=user@host scripts/deploy-amem.sh    # full gated deploy (AMEM_HOST required)
```

`scripts/deploy-amem.sh` does, in order: build/verify the release binary (checks the graph route
strings are present and the feature set matches the deployment), `scp` to `<remote>/.new` and
`mv` atomically onto `~/.local/bin/amem` (a half-written binary is never live), backup the old
binary as `amem.bak-<timestamp>`, `systemctl --user restart amem`, then verify `GET /v1/health`
(graph serving, vector phase) and the graph navigation surface, failing loudly if any check is
red. The systemd unit is a **user** unit: `systemctl status amem` without `--user` reports an
unrelated non-existent unit.

First-time install (or moving from the retired container design): `deploy/install.sh` installs
the binary and unit, copies timers, `systemctl --user daemon-reload`, `enable --now
amem.service`, prints the health body. `deploy/systemd/README.md` explains why the unit lives in
`~/.local/share/systemd/user/`. The boot start for user units requires lingering
(`loginctl enable-linger <user>`), so the user's units start without an interactive login.

## 3. `amem.service` (the live unit)

| setting | value | why |
|---|---|---|
| `ExecStart` | `%h/.local/bin/amem` | one binary, one process |
| `AGENT_MEMORY_BIND_ADDR` / `PORT` | `0.0.0.0` / `7420` | REST and MCP on the same port |
| `AGENT_MEMORY_DATA_DIR` | `%h/.local/share/amem/data/rest` | the store (must be absolute) |
| `FASTEMBED_CACHE_DIR` | `%h/.local/share/amem/data/models` | ONNX model cache |
| `AGENT_MEMORY_ENTITY_GRAPH` | `true` | graph services on in production |
| `AGENT_MEMORY_CONCEPT_GRAPH` | `true` | concept graph on in this deployment (opt-in in code; see `PRODUCTION-READINESS` for its memory budget) |
| `AGENT_MEMORY_ALLOWED_HOSTS` | LAN host + hostname + localhost | Host-header guard |
| `EnvironmentFile` | `-%h/.config/amem/llm-key.env`, `-%h/.config/amem/bearer.env` | `-` = optional; secrets never in the unit |
| `TimeoutStartSec=90`, `Restart=always`, `RestartSec=5`, `KillMode=mixed` | | boot has a budget; crash restarts; SIGTERM drains the fulltext/usage flush (tested) |

`GET /v1/health` reports `build.build_id` (version + commit + dirty flag), `store.data_dir`,
`store.live_items`, `vector_index.phase`, `entity_graph_serving`, and `graph_coverage` (knowledge items, covered knowledge items, ratio, telemetry items — `available:false` when the graph is not serving).

## 4. Scheduled jobs (systemd user timers, UTC)

Each scheduled job is a dedicated oneshot service calling a binary subcommand (`amem job …`);
the `amem-job@.service` template stays for ad-hoc scripts.

| timer | schedule (UTC) | runs | what it does |
|---|---|---|---|
| `amem-consolidate-cron.timer` | `*-*-* 05:00:00 UTC` | `amem-consolidate.service` → `amem job consolidate` | `POST /v1/memory/consolidate` with `rescore_importance`, `infer_types`, `archive_grace_days: 365`, `synthesise: true`; rotates the 47 MB JSON log (keep 4 gz), writes a one-line summary, keeps at most 10 failure bodies, exits non-zero loudly |
| `amem-backup.timer` | `05:30:00 UTC` | `amem-backup.service` → `amem job backup --verify` | store backup (see `DISASTER-RECOVERY.md`) |
| `amem-no-loss-gate.timer` | `05:45:00 UTC` | `amem-no-loss-gate.service` → `amem job no-loss-gate` | pre/post knowledge count gate (see `KNOWLEDGE-PRESERVATION.md`) |
| `amem-consolidate-health.timer` | `07:00:00 UTC` | `amem-consolidate-health.service` → `amem job consolidate-health` | checks the consolidation result (zero-validated conflicts, errors) and alerts |
| `amem-metrics-append.timer` | `08:05:00 UTC` | `amem metrics --append` | appends the metrics series sample (see `OBSERVABILITY.md`) |

They used to be crontab lines with `CRON_TZ=UTC`, which Debian cron ignored (silently running
one hour early); the timers state the timezone and `systemd-analyze calendar "*-*-* 05:00:00 UTC"`
verifies the schedule **without waiting for it to fire**. That checkability is the reason.

> **Known open problem (DEF-038, WP-2):** the consolidate job has been failing with
> `consolidate HTTP 000000` in `~/.local/state/amem/consolidation-summary.log` and zero-byte
> `consolidate-error-*.body` files since 2026-12-03; see the roadmap for the diagnosis steps.

## 5. Operating commands

```bash
systemctl --user status amem
systemctl --user restart amem            # never while a rebuild/consolidation you care about is running
journalctl --user -u amem -f             # service log (info filter: amem=info)
systemctl --user list-timers --all | grep amem
systemctl --user start amem-consolidate.service       # run the consolidation job now
systemctl --user start 'amem-job@amem-backup.sh.service'  # script-based jobs use the template
systemctl --user daemon-reload           # after editing any unit file
```

Verification after a deploy/restart:

```bash
curl -s http://127.0.0.1:7420/v1/health | jq '{status, build: .build.build_id, dirty: .build.git_dirty, items: .store.live_items, vec: .vector_index.phase}'
curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:7420/v1/health            # 200
curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:7420/v1/graph/stats         # 401 without bearer
```

`amem --version` prints the build identity (version + commit + dirty flag); the running binary
must match the commit the gate certified.

## 6. Rollback and recovery

- The deploy script keeps the previous binary as `~/.local/bin/amem.bak-<UTC timestamp>`; roll
  back by copying it back and `systemctl --user restart amem` (an explicit `--rollback` flag is
  not verified — see review tracking I-13).
- A store restore is a different procedure: [`DISASTER-RECOVERY.md`](DISASTER-RECOVERY.md)
  (VERIFIED restore path), with [`KNOWLEDGE-PRESERVATION.md`](KNOWLEDGE-PRESERVATION.md) as the
  pre/post count gate for any operation that touches stored knowledge.
- Stop the service (`systemctl --user stop amem`) before any offline copy/import of the store.

## 6b. Container (optional, not the production path)

The production deployment is native systemd. For a container/local run the repository ships
`Containerfile` (multi-stage `rust:1.95-slim` build → `debian:bookworm-slim` runtime, non-root
`amem` user, `VOLUME /data`, `EXPOSE 7420`, healthcheck on `/v1/health`), `docker-compose.yml`
(one `amem` service on 7420 with the `amem-data` volume; bearer and LLM key from the
environment; concept graph off there by default) and `.dockerignore`. Default server features
are built (`entity-graph`, `code-index`); `llm` is opt-in. `AGENT_MEMORY_DATA_DIR` in the image
is `/data/store` (absolute).

```bash
podman build -t agent-memory .
podman run -d --name amem -p 7420:7420 -v amem-data:/data \
  -e AGENT_MEMORY_BEARER_TOKEN=... agent-memory
curl -s http://127.0.0.1:7420/v1/health
```

## 7. Troubleshooting

| symptom | first checks |
|---|---|
| consolidation failing `HTTP 000000` | DEF-038 in the roadmap; run the script by hand with `bash -x`, inspect the service around 05:00 UTC, check `consolidation-summary.log` |
| `401` on every call | bearer token required: `~/.config/amem/bearer.env` (service) and the hooks' `AGENT_MEMORY_TOKEN_FILE` (`~/.hermes/amem-bearer`) must carry the same token |
| service not starting | `journalctl --user -u amem -n 100`; `AGENT_MEMORY_DATA_DIR` must be absolute and writable; port 7420 free |
| health says ok but graph empty | `AGENT_MEMORY_ENTITY_GRAPH` unset in the unit, or the binary was built without `entity-graph` — the gate's `features` task exists for exactly this |
| timers not firing | `systemctl --user list-timers --all`; lingering enabled (`loginctl show-user <user> -p Linger`); `systemd-analyze calendar "<expr>"` |
| disk full (`ENOSPC`) | see the disk notes in `QUEUE-MASTER` (2026-12-16 incident); the store must not be written while the volume is at 100 % |

`amem job consolidate` bounds the LLM pass (DEF-052): `AMEM_CONSOLIDATE_LLM_MAX_CALLS`
(default 150) and `AMEM_CONSOLIDATE_LLM_DEADLINE_SECS` (default 1200) are injected into the request
options unless `AMEM_CONSOLIDATE_OPTS` sets them explicitly; steps skipped by the budget are
counted (`llm_budget_skipped`, `llm_deadline_hit`) and deterministic steps still run.

**Store size (DEF-054):** `/v1/health` `store.redb_bytes` and `store.redb_bytes_per_item` show
file growth; `amem job backup` records `redb_bytes=` in its manifest. `amem job compact`
(`POST /v1/store/compact`) runs redb's own compaction and reports the measured before/after
sizes — measured 2026-12-18 with redb 2.6.3 it does NOT shrink this store (the closed file grew 4.7 MB →
8.9 MB in the integration test; a repeat compact returns false without shrinking). Do not run it on production until DEF-054b
(store rebuild) exists.

**Deploy tracking (spec-44):** every `scripts/deploy-amem.sh` run appends a row to
`~/.local/share/amem/deploy-history.tsv` (timestamp, sha256, size, backup name) and keeps the newest
`DEPLOY_KEEP_BAKS` (default 3) `amem.bak-*` backups beside the binary; older ones are moved (never
deleted) to `~/.local/share/amem/retired-bin/` with a `MANIFEST.tsv` (name, size, sha256, mtime).
