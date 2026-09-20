# systemd: running amem natively, and starting at boot

**User requirement (2026-09-20, verbatim):** *"also add entry in systemd to
always run amen as system starts!"*

The unit files are in this directory:
- `agent-memory-rest.service`
- `agent-memory-mcp.service`

---

## Why a user unit can start at boot

`systemd --user` units normally start only when the user logs in. Two things
make boot-start work here, and **both are already true on lnx** (verified
2026-09-20):

1. **`Linger=yes`** for `mvcorrea` — `loginctl show-user mvcorrea` reports
   `Linger=yes`. Linger tells systemd to start the user's `default.target` at
   boot, with no login.
2. **`[Install] WantedBy=default.target`** in the unit — so `systemctl --user
   enable` links it into `default.target` and it comes up with the user manager.

The container units already rely on exactly this: they carry
`[Install] WantedBy=default.target` and appear in `systemctl --user
list-dependencies default.target`.

## Install (do NOT run until the cutover is actually being executed)

The units must live in `~/.config/systemd/user/` — **not** in
`~/.config/containers/systemd/`, which is for quadlet-generated units.

```bash
LNX=mvcorrea@10.10.10.217
scp deploy/systemd/agent-memory-rest.service \
    deploy/systemd/agent-memory-mcp.service  $LNX:/tmp/
ssh $LNX 'mkdir -p ~/.config/systemd/user && \
          cp /tmp/agent-memory-*.service ~/.config/systemd/user/ && \
          systemctl --user daemon-reload'
```

## ⚠ A unit file with the same name SHADOWS the container's unit

This was observed live and is the main hazard of this step. A user unit at
`~/.config/systemd/user/agent-memory-rest.service` **overrides** the
quadlet-generated `/run/user/1000/systemd/generator/agent-memory-rest.service`.
`systemctl --user show agent-memory-rest.service -p FragmentPath` flips from the
generator path to the user path immediately, while the **already-running**
container process is unaffected.

Consequence: the *definition* silently becomes the native one while production
still runs the container. A later `systemctl --user restart` — a routine-looking
action — would then start the native service instead, without any deliberate
cutover.

**Therefore: install the native units only at the moment of cutover**, and
verify `FragmentPath` afterwards. To back out before cutting over:

```bash
ssh $LNX 'rm -f ~/.config/systemd/user/agent-memory-{rest,mcp}.service && \
          systemctl --user daemon-reload'
# then confirm the generator path is authoritative again:
ssh $LNX 'systemctl --user show agent-memory-rest.service -p FragmentPath --value'
# expect: /run/user/1000/systemd/generator/agent-memory-rest.service
```

## Enable and start

```bash
ssh $LNX 'systemctl --user enable --now agent-memory-rest.service agent-memory-mcp.service'
# verify it is wired to boot:
ssh $LNX 'ls -la ~/.config/systemd/user/default.target.wants/ | grep memory'
ssh $LNX 'systemctl --user is-enabled agent-memory-rest.service'   # -> enabled
```

## Verify

```bash
ssh $LNX 'systemctl --user is-active agent-memory-rest.service; \
          curl -sf http://localhost:7420/v1/health; echo'
# and the boot-time guarantee, without rebooting:
ssh $LNX 'systemctl --user show agent-memory-rest.service -p WantedBy,FragmentPath,Restart'
```

Expected: `WantedBy=default.target`, `FragmentPath` under
`~/.config/systemd/user/`, `Restart=always`.

## Restart behaviour

Both units carry:

```
Restart=always
RestartSec=5
TimeoutStartSec=90
```

`TimeoutStartSec=90` exists because the REST service loads a ~1.1 GB concept
graph at start, and the ONNX model cache on first use; the container used a 60 s
health start period for the same reason.

## The port is load-bearing

`AGENT_MEMORY_BIND_PORT=7420` must not change. The Hermes hook chain
(`pre_llm_call`, `pre_tool_call` with `fail_closed: true`, `post_tool_call`,
`on_session_end`) talks to `http://10.10.10.217:7420`, and the containers carry
`Environment=AGENT_MEMORY_URL=http://10.10.10.217:7420` with a 30 s timeout. Change
the port and every task starts failing closed.

## Rollback

Stop and disable the native units, remove the files, `daemon-reload`, then start
the container units. Both read the **same** data directory, so no data is
re-copied — but only one may run at a time (redb is single-writer).
