# systemd: running amem natively, and starting at boot

**User requirement (2026-09-20, verbatim):** *"also add entry in systemd to
always run amen as system starts!"* — plus *"try to keep everything under the
~/.local folder"*.

**Topology since spec-01 Phase 2 (2026-09-20):** amem is ONE process. The
single binary `~/.local/bin/amem` serves the REST routes (`/v1/*`) and the
MCP tool surface (`/mcp`) on the one listener — port 7420 — over one store
(`data/rest`). The former second unit/second process
(`agent-memory-mcp.service`, port 7421, own redb under `data/mcp`) is
retired; its store was left on disk untouched. See
`docs/ops/SINGLE-PROCESS-TOPOLOGY.md`.

Unit file in this directory:
- `amem.service`

---

## Where these get installed — and why that matters

**Install to `~/.local/share/systemd/user/`, NOT `~/.config/systemd/user/`.**

`systemd-analyze --user unit-paths` lists search paths in precedence order
(earlier wins). Measured on lnx:

| # | path | note |
|---|---|---|
| 5 | `~/.config/systemd/user` | **would win** — and shadow the container |
| 9 | `/run/user/1000/systemd/generator` | the container's quadlet units |
| 10 | `~/.local/share/systemd/user` | loses to the generator |

This ordering is the whole point. A unit in `~/.config/systemd/user` **shadows**
the container's unit the moment it is copied — observed live — while the running
container is unaffected. The definition silently becomes native, so a later
routine `systemctl --user restart` would start the native service without any
deliberate cutover.

Placing the units at `~/.local/share/systemd/user` (below the generator) means:

- **No shadowing.** `FragmentPath` still resolves to the container's generated
  unit, verified after install: the native units are simply inert.
- **Everything stays under `~/.local`**, per the user's preference.
- **The cutover becomes explicit.** The native service takes over only when the
  quadlet `.container` files are removed — a deliberate act.

## Why a user unit can start at boot

`systemd --user` units normally start only on login. Two things make boot-start
work here, and **both are already true on lnx** (verified 2026-09-20):

1. **`Linger=yes`** for `mvcorrea` — `loginctl show-user mvcorrea` reports it.
   Linger starts the user's `default.target` at boot, with no login.
2. **`[Install] WantedBy=default.target`** in the unit, so `systemctl --user
   enable` links it into `default.target`.

The container units rely on exactly this already.

## Install

```bash
LNX=mvcorrea@10.10.10.217
scp deploy/systemd/amem.service  $LNX:/tmp/
ssh $LNX 'mkdir -p ~/.local/share/systemd/user && \
          cp /tmp/amem.service ~/.local/share/systemd/user/ && \
          systemctl --user daemon-reload'
```

**Retiring the old units** (after installing `amem.service`): stop and disable
the two phase-1 units and remove their files, then enable the single one —

```bash
ssh $LNX 'systemctl --user stop agent-memory-rest.service agent-memory-mcp.service 2>/dev/null; \
          systemctl --user disable agent-memory-rest.service agent-memory-mcp.service 2>/dev/null; \
          rm -f ~/.local/share/systemd/user/agent-memory-rest.service \
                ~/.local/share/systemd/user/agent-memory-mcp.service; \
          systemctl --user daemon-reload && \
          systemctl --user enable --now amem.service'
```


Verify no shadowing occurred — this must print the **generator** path while the
container is still the intended runtime:

```bash
ssh $LNX 'systemctl --user show amem.service -p FragmentPath --value'
# expect: /run/user/1000/systemd/generator/...container unit... (or nothing
# once the quadlet is gone) — i.e. NOT ~/.local/share/systemd/user/amem.service
# until you deliberately remove the container unit.
```

## Enable and start (at cutover)

```bash
ssh $LNX 'systemctl --user enable --now amem.service'
ssh $LNX 'systemctl --user is-enabled amem.service'      # -> enabled
```

**What `enable` actually does here — verified 2026-09-20.** Because the unit
lives in `~/.local/share/systemd/user`, enabling creates a symlink in
`~/.config/systemd/user/default.target.wants/` pointing back at it:

```
Created symlink ~/.config/systemd/user/default.target.wants/amem.service
   → ~/.local/share/systemd/user/amem.service
```

That symlink is **persistent** (it is in `~/.config`, not `/run`), which is what
makes the service come back after a reboot. Contrast the container's units: they
resolve to `generated` and their `default.target.wants` symlink lives under
`/run/user/1000/systemd/generator/`, so it is **regenerated at boot** rather than
stored — the container gets boot-start from the quadlet generator, not from an
enabled unit. The native units need the real `enable` shown above.

Boot-start also depends on `Linger=yes` (already set for this account); without
it, the user manager would not start until someone logged in.


## Verify

```bash
ssh $LNX 'systemctl --user is-active amem.service
          curl -sf http://localhost:7420/v1/health; echo
          systemctl --user show amem.service -p WantedBy,Restart,FragmentPath'
```

Also verify BOTH surfaces answer on the one port:

```bash
ssh $LNX 'curl -sf http://localhost:7420/v1/health; echo          # REST liveness
          curl -s -X POST http://localhost:7420/mcp \
               -H "content-type: application/json" \
               -H "accept: application/json, text/event-stream" \
               -d "{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"probe","version":"0"}}}" | head -c 200; echo'
```

Nothing listens on 7421 any more — the MCP surface moved inside the 7420
process (`POST http://10.10.10.217:7420/mcp`).


Expected: active, `{"status":"ok"}`, `WantedBy=default.target`,
`Restart=always`, and `FragmentPath` now under `~/.local/share/systemd/user/`.

## Restart behaviour

The single unit carries `Restart=always`, `RestartSec=5`, `TimeoutStartSec=90`.
The 90 s start timeout exists because the REST service loads a ~1.1 GB concept
graph (plus the ONNX model cache on first use); the container used a 60 s health
start period for the same reason.

Paths use systemd's `%h` specifier rather than a hardcoded `/home/mvcorrea`, so
the units do not break if the account or home path ever changes.

## The port is load-bearing

`AGENT_MEMORY_BIND_PORT=7420` must not change. The Hermes hook chain
(`pre_llm_call`, `pre_tool_call` with `fail_closed: true`, `post_tool_call`,
`on_session_end`) talks to `http://10.10.10.217:7420`, and the containers carry
`AGENT_MEMORY_URL=http://10.10.10.217:7420` with a 30 s timeout. Change the port
and every task starts failing closed.

## Where amem keeps its things on lnx

Everything amem-owned sits under `~/.local`, except the live data directory,
which cannot move while the container bind-mounts it:

| what | path |
|---|---|
| binaries | `~/.local/bin/amem` (the only binary since Phase 2) |
| units (this dir) | `~/.local/share/systemd/user/` |
| verified backup | `~/.local/share/amem/backups/pre-native-<ts>/` |
| rehearsal copy | `~/.local/share/amem/scratch/` |
| **live data (do not move yet)** | `~/podman/PROJECTS/on-research/experiments/agent-memory/data/` |
| **retired store (left in place)** | `~/.local/share/amem/data/mcp/` — no process writes it since Phase 2; do not delete until a review says so |

The live data path is referenced by the running container
(`Volume=/podman/.../data:/data`) and by the amem REST/MCP units. Relocating it
is a separate, deliberate step — after the container is gone — not part of the
tidy-up.

## Rollback

Stop and disable the native unit, remove the file from
`~/.local/share/systemd/user/`, `daemon-reload`, then start the container unit.
The container reads the **same** data directory, so nothing is re-copied — but
only one may run at a time (redb is single-writer).

Rollback to the pre-Phase-2 two-process topology additionally needs the old
`agent-memory-mcp` binary rebuilt (`cargo build --release -p agent-memory-mcp`
no longer produces it — the crate is library-only) and the old
`agent-memory-mcp.service` restored from git history. That is deliberate: the
second process existed only to lose writes into its own empty store (spec-01
P1–P4).
