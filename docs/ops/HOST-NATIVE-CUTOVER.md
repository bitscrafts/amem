# HOST-NATIVE-CUTOVER.md — runnable procedure

> **Status: historical (dated record).** Kept for provenance; it describes the state at its own date, not the current system — see `docs/INDEX.md` for the catalogue and `HANDOFF.md` for current state.

Executable companion to
[`host-native-migration-caveats.md`](./host-native-migration-caveats.md). Read the
caveats first; this file is the sequence with the exact commands.

Every step below is **ordered** and **not combinable**. Steps 4–6 are the
unavailability window: the service is down between them by design (see C2 —
redb is single-writer, so there is no both-running overlap).

Throughout, `$DATA` is the live data directory:

```bash
DATA=~/podman/PROJECTS/on-research/experiments/agent-memory/data
HOST=user@host
```

---

## Step 1 — Baseline the knowledge (the "must not lose" reference)

Run BEFORE touching anything. Record the output; every later step refers to it.

```bash
ssh $HOST '
  set -e
  DATA='$DATA'
  echo "== inventory =="
  find "$DATA" -type f -printf "%s\t%p\n" | sort -rn | head -20
  echo "== totals =="
  du -sh "$DATA"
  echo "== item count (the number that must survive) =="
  curl -sf "http://localhost:7420/v1/memory/workspace/catalog" | \
    python3 -c "import sys,json; d=json.load(sys.stdin); print(len(d) if isinstance(d,list) else d)"
'
```

**Completion criterion**: you have (a) a file inventory with sizes, (b) a total
size, (c) an item count. Store them in the migration log.

## Step 2 — Back up the WHOLE data directory

Not the redb file alone (C1). The 1.1 GB concept graph and the fulltext index
are part of the store.

```bash
ssh $HOST '
  set -e
  DATA='$DATA'
  OUT="$DATA/../pre-native-backup-$(date -u +%Y%m%dT%H%M%SZ)"
  mkdir -p "$OUT"
  # Service may be running; a file copy is fine for a cold-ish backup, but the
  # redb file is locked — copy it and verify the size matches step 1.
  rsync -a --info=progress2 "$DATA/" "$OUT/"
  echo "$OUT"
  du -sh "$OUT"
  find "$OUT" -type f | wc -l
'
```

**Completion criterion**: file count and total size match step 1. If they do not,
stop — do not proceed to step 3.

## Step 3 — Build, and verify compatibility both ways

Build in the dev container, then check the artifact's glibc requirement against
host (C4). Do not skip the check on the assumption that it holds.

```bash
# in the dev container
cd /projects/amem
export PATH="/usr/local/cargo/bin:$PATH" CARGO_HOME=/usr/local/cargo RUSTUP_HOME=/usr/local/rustup
cargo build --release -p agent-memory-server -p agent-memory-mcp
ls -la target/release/agent-memory-server target/release/agent-memory-mcp
ldd --version | head -1                      # this side
ssh $HOST 'ldd --version | head -1'           # target side
```

**Completion criterion**: both binaries exist, and the target glibc is **>=** the
build-side glibc. If the target is older, build on host instead.

## Step 4 — Stop the container and confirm the lock is released

amem runs under **quadlet/systemd**, not podman-compose (verified: the
containers carry no compose-project label). So `systemctl --user stop` is the
correct control — and the generated unit has a proper stop path
(`ExecStop=/usr/bin/podman rm -v -f -i --cidfile=…`), so the container is removed
and the redb lock released.

```bash
ssh $HOST '
  systemctl --user stop agent-memory-rest.service agent-memory-mcp.service
  systemctl --user is-active agent-memory-rest.service || echo "stopped"
  podman ps --format "{{.Names}}" | grep agent-memory || echo "no amem containers running"
  # The real check: nothing may still hold the database file.
  fuser -v ~/podman/PROJECTS/on-research/experiments/agent-memory/data/rest/agent-memory.redb 2>&1 || echo "lock released"
'
curl -s -m 5 -o /dev/null -w 'amem_http=%{http_code}\n' http://192.0.2.10:7420/v1/health
```

**Completion criterion**: units inactive, no amem containers, `fuser` shows no
holder, and `amem_http=000`. **The service is now down** — expected; do not
"fix" it by restarting the container.

**On `Restart=always`:** the container units set it, so it is worth being precise
— a *manual* `systemctl stop` moves the unit to `inactive`, and `Restart=` only
applies to unexpected exits, so it will not fight the stop. Confirmed available:
`CanStop=yes`, `RefuseManualStop=no`. If a unit ever does come back on its own,
that is a signal to stop and re-read rather than to retry the stop harder.

## Step 4b — Remove the container definition (this IS the cutover)

This is the act that actually hands over. Until now the native units are inert:
they sit at `~/.local/share/systemd/user`, which is **below** the quadlet
generator in systemd's search order, so the container's generated unit still
wins. Removing the quadlet `.container` files is what makes the native unit
authoritative (see C12 and `deploy/systemd/README.md`).

```bash
ssh $HOST '
  mkdir -p ~/.config/containers/systemd.retired
  mv ~/.config/containers/systemd/agent-memory-rest.container \
     ~/.config/containers/systemd/agent-memory-mcp.container \
     ~/.config/containers/systemd.retired/
  # If a compose-style network unit exists for amem, retire it too:
  [ -f ~/.config/containers/systemd/agent-memory.network ] && \
     mv ~/.config/containers/systemd/agent-memory.network \
        ~/.config/containers/systemd.retired/ || true
  systemctl --user daemon-reload
  systemctl --user reset-failed 2>/dev/null || true
'
```

Move aside, never delete — the retired files are the rollback.

**Completion criterion**: the generator no longer produces an amem unit, and the
native unit is what systemd resolves:

```bash
ssh $HOST 'systemctl --user show agent-memory-rest.service -p FragmentPath --value'
# expect ~/.local/share/systemd/user/agent-memory-rest.service
```


## Step 5 — Install the binaries

`~/.local/bin` already holds live tools — add, never overwrite (C5).

```bash
scp /projects/amem/target/release/agent-memory-server \
    /projects/amem/target/release/agent-memory-mcp \
    $HOST:~/.local/bin/
ssh $HOST 'chmod +x ~/.local/bin/agent-memory-server ~/.local/bin/agent-memory-mcp; ls -la ~/.local/bin/agent-memory*'
```

**Completion criterion**: both binaries present and executable, and no
pre-existing entry in `~/.local/bin` changed.

## Step 6 — Start the native unit and verify parity

The native unit must reproduce the container's interface **exactly** (C10).

```bash
ssh $HOST '
  systemctl --user start agent-memory-rest.service   # the NEW native unit
  sleep 5
  curl -sf http://localhost:7420/v1/health
  echo
  systemctl --user is-active agent-memory-rest.service
'
# parity checks against step 1
ssh $HOST 'curl -sf "http://localhost:7420/v1/memory/workspace/catalog" | python3 -c "import sys,json; d=json.load(sys.stdin); print(\"items:\", len(d) if isinstance(d,list) else d)"'
```

Required env on the native unit (same values as the container, paths rewritten
to host locations):

```
AGENT_MEMORY_BIND_ADDR=0.0.0.0
AGENT_MEMORY_BIND_PORT=7420
AGENT_MEMORY_DATA_DIR=<DATA>/rest
FASTEMBED_CACHE_DIR=<DATA>/models
```

**Completion criterion**: health 200; **item count identical to step 1**; a
spot-check search returns the same top result as before the cutover.

## Step 7 — Only now: cron and log rotation

Two separate changes (C7, C6). Neither is part of the cutover.

```bash
ssh $HOST 'crontab -l | grep -n consolidat'   # inspect before editing
ssh $HOST 'ls -la $DATA/consolidation.log'    # currently ~47.5 MB per run
```

## Step 8 — Retire the container LAST

Do not delete the image. Keep it as the rollback until the native service has
served the hooks cleanly for a sustained period.

```bash
ssh $HOST 'podman images localhost/agent-memory'
# Only after: several days of clean operation, item count still matching step 1,
# and the hooks reporting no failed gate.
```

---

## Rollback (any step)

The container path still works, and the data directory is untouched by the
cutover, so rollback is: stop the native unit → start the container units →
verify item count. Because both read the **same** data directory (C2), rollback
restores service without re-copying anything.

## Verification the hooks survived

The hook chain depends only on port 7420 and the three endpoints (C8).

```bash
# in the dev container
hermes hooks doctor
curl -s -m 8 -o /dev/null -w 'health=%{http_code}\n' http://192.0.2.10:7420/v1/health
ls -la /root/.hermes/state/amem-gate/          # no stale .query accumulation (C9)
```

Then run a throwaway session that makes one tool call and confirm all four
records appear (gate / ledger / task-completion / mark cleared).
