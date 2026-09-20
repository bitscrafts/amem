# RETIRED: the two-process topology (and why it failed)

**Status**: **RETIRED 2026-09-20** by spec-01 Phase 2. Replaced by the
single-process `amem` (`docs/ops/SINGLE-PROCESS-TOPOLOGY.md`).
**Rule (user directive, standing)**: never delete an entry here. This is the
record of a decision and its reversal — the discarded option, the reason, and
the evidence. Superseded material is kept so the register can answer *"was this
ever tried, and did we rule it out?"*

---

## What was retired

Three successive shapes, each replaced by the next:

```
ERA 1 — containers (quadlet, rootless podman)          retired 2026-09-20 12:16
  agent-memory-rest.container   :7420   data/rest      (defs dated 2026-09-16)
  agent-memory-mcp.container    :7421   data/mcp     ← proxy mode (see below)
  agent-memory.network          (shared podman network)

ERA 2 — native pair (systemd user units)               lived ~3 h, 2026-09-20
  agent-memory-rest.service     :7420   data/rest      installed 12:16
  agent-memory-mcp.service      :7421   data/mcp       retired  15:15
                                                        ← LOCAL mode (the bug)

ERA 3 — native single process (current)                from 2026-09-20
  amem.service                  :7420   data/rest
                                   ├── /v1/*   REST
                                   └── /mcp    MCP
```

## The design, and why it looked reasonable

One binary per transport, each a thin shell over the same core library, each
independently deployable:

| Surface | Port | Binary | Intended store |
|---|---|---|---|
| REST (`/v1/*`) | 7420 | `agent-memory-server` | `data/rest` |
| MCP (`/mcp`) | 7421 | `agent-memory-mcp` | `data/rest` (shared) |

The separation bought: independent restarts, a transport failure not taking the
other surface down, and the ability to run the MCP surface only where an MCP
client needed it. Those are real benefits, and they are why the shape was chosen
— they are not being dismissed.

**The critical fact: `agent-memory-mcp` had TWO modes**, selected at startup by
one environment variable (`agent-memory-mcp/src/main.rs:42`):

- **`AGENT_MEMORY_REST_URL` SET → proxy mode.** The process forwards every tool
  call to the REST service over HTTP (`AgentMemoryClient`). Both surfaces then
  share the single REST-owned `redb`. Correct behaviour.
- **`AGENT_MEMORY_REST_URL` UNSET → local mode.** The process opens **its own**
  `redb` at `AGENT_MEMORY_DATA_DIR`. This is the default.

## What went wrong (the exact causal chain)

**Era 1 was correct.** The container-era unit *did* set proxy mode — verified in
the retired quadlet definition:

```ini
# ~/.config/containers/systemd.retired/agent-memory-mcp.container
Environment=AGENT_MEMORY_REST_URL=http://agent-memory-rest:7420
Environment=AGENT_MEMORY_DATA_DIR=/data/mcp
```

So in the container era the MCP surface genuinely shared the REST store. The MCP
`data/mcp` directory existed but was **not** the source of truth.

**Era 2 dropped the variable.** When the pair was rewritten from quadlet
containers to native systemd units (`5b6b422`, "native systemd units for
boot-start"), the new MCP unit carried over `AGENT_MEMORY_DATA_DIR` but **not**
`AGENT_MEMORY_REST_URL`. Verified across every commit that ever touched the file:

```
$ for c in $(git log --format=%h -- deploy/systemd/agent-memory-mcp.service); do
    git show $c:deploy/systemd/agent-memory-mcp.service | grep -c REST_URL; done
0   # d9fe2d6
0   # a1c0706
0   # 0286cd2
0   # 5b6b422   ← the file's first appearance; never had it
```

With the variable absent, the binary took the **default local-mode** branch and
opened its own store. The failure mode is worth stating precisely: **the unsafe
configuration was the one you got by forgetting a variable**, and nothing
anywhere reported which store the process had bound.

**The consequence, measured live:**

- `catalog_memory` returned `[]` for **every** topic tried (`workspace`,
  `agent-memory`, `hermes`, `pii`, `pidag`, `research`, `insights`,
  `infrastructure`).
- A probe written through `store_insight` returned `{"stored":true}` and appeared
  only in that private store; a REST `DELETE` of the same key returned **404**,
  proving the stores did not share data.
- The private store: `data/mcp/agent-memory.redb` = **1,589,248 bytes**, vs
  `data/rest/agent-memory.redb` = **8,957,952 bytes**.

**Why it went unnoticed**: nothing consumed `:7421`. `pi` used
`AGENT_MEMORY_URL=…:7420` (REST); the Hermes integration is a separate Python
bridge that also speaks REST on 7420; no config referenced the port. So the harm
was **latent** — the endpoint was a silent knowledge-losing trap that no client
had yet stepped in. Two separate failures had to coincide: a dropped env var and
an unconsumed port.

**And a second defect hid behind the first:** `GET /v1/health` returned a bare
`{"status":"ok"}` — **byte-identical** between a correct deployment and this
broken one. The service that was serving an empty store reported exactly the same
health as the one serving 934 real items. Liveness was no evidence of
correctness. That is now fixed (`store.data_dir`, `store.live_items`,
`store.empty` + a note naming this very symptom).

## Why retirement, not repair

The one-line repair existed and was rejected as the *primary* fix: set
`AGENT_MEMORY_REST_URL=http://127.0.0.1:7420` on the MCP unit (proxy mode is
implemented; `impl MemoryService for AgentMemoryClient`, `client.rs:419`).

**Rejected because it preserves the failure mode.** Proxy mode still means two
processes, two ports, two units, and a mode fork whose *default* branch is the
wrong one. The next reinstall, unit rewrite, or copy-paste reproduces the same
silent divergence — exactly as the container→native rewrite did. Repairing the
variable fixes today's symptom and keeps the trap.

**Chosen instead**: merge the MCP router onto the REST router over the **same**
`Arc<dyn MemoryService>` (one `Router::merge` in `routes::build_router`), delete
the standalone binary, and with it the mode fork. A second store becomes
**unrepresentable** rather than merely unlikely. Recorded in
`docs/ops/SINGLE-PROCESS-TOPOLOGY.md`; contract in
`specs/01-idle-time-condensation-v1.md` (Phase 2, R8–R12).

**Also rejected**: keeping `agent-memory-mcp`'s `[[bin]]` target "for
compatibility". A leftover binary is precisely how a consumer silently returns to
the local-mode fork, so the bin target and `src/main.rs` were removed (guardrail
G9).

## What was given up, honestly

- **Independent restart granularity.** A crash now takes both surfaces down
  together. Accepted: they share one store, so a crash in either was never
  independent in any meaningful sense, and `Restart=always` brings the one unit
  back.
- **Transport isolation.** An MCP transport bug can now affect the REST surface.
  Accepted for the same reason, and the merge is one line in one router.
- **Running MCP-only deployments.** Not a real requirement here — every consumer
  of this host's amem uses REST.

## What was kept, deliberately

- **The retired store `~/.local/share/amem/data/mcp/` stays on disk**, unpointed
  at (guardrail G8/N5). It holds no unique knowledge, but deleting
  knowledge-adjacent data is a knowledge-preservation-gated operation, not a
  side effect of a topology change. Remove it later, deliberately, with the
  pre/post checks in `KNOWLEDGE-PRESERVATION.md`.
- **The retired quadlet definitions** at
  `~/.config/containers/systemd.retired/` and the retired native pair at
  `~/.local/share/systemd/user.retired/`. Rollback is a move-back, not a
  reconstruction. (For a *fresh clone* the native pair's repo copies were deleted
  in `d9fe2d6`, so recover them from git history:
  `git show d9fe2d6^:deploy/systemd/agent-memory-mcp.service`.)
- **The old binaries** `agent-memory-server` / `agent-memory-mcp` in
  `~/.local/bin/`, for the same reason.

## Lessons that generalise

1. **A default branch that is wrong is worse than a required setting.** An env
   var whose *absence* silently selects a different data store cannot be
   forgotten safely.
2. **A liveness probe is not a correctness probe.** Two services on two different
   stores both answered `{"status":"ok"}`. Health that cannot express the failure
   it exists to catch is worse than no health endpoint, because it manufactures
   confidence.
3. **A rewrite is a place configuration is lost.** The container→native port
   dropped one line, and the regression was invisible for hours and would have
   been invisible for weeks had nothing consumed the port. When porting a
   service, diff its *environment*, not just its command.
4. **"Shared data directory" was never actually possible for two processes.**
   `redb` takes an exclusive lock, so running both binaries against one store
   fails to open — two stores was the only reachable outcome of the design, not a
   misconfiguration of it. A design whose documentation describes something the
   storage engine forbids is a design that has not been tested.
