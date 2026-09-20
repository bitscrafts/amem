# Caveats — deploying the single-process `amem` (spec-01 Phase 2)

**Status**: written 2026-09-20, before the host cutover. Implementation is
committed (`d9fe2d6` R8–R12 · `54b4d3c` R13 · `dcd34e2` filter scoping) and
verified in-process; the host still runs the **old two-service pair**.
**Verified against**: the live host, the live hooks, and the repo at `a9f22fa`.

Read this before touching lnx. The steps are in
`docs/ops/SINGLE-PROCESS-TOPOLOGY.md`; this file is the *why it is not obvious*.

---

## K1. The Hermes hooks reference the OLD unit names — self-heal will silently die

**This is the one that will bite if it is missed, and it has already bitten once.**

`/root/.hermes/hooks/agent-memory-restart.sh:28`:

```bash
UNITS="agent-memory-rest.service agent-memory-mcp.service"
```

and it restarts them by name (`:54`). `agent-memory-gate.sh` calls that helper
as its auto-recovery (`:128`) and its failure message tells a human to run
`systemctl --user status agent-memory-rest.service` (`:154`).

After the cutover those two units **cease to exist** — one unit, `amem.service`,
replaces them. So:

- the helper would run `systemctl --user start agent-memory-rest.service`
  and get *"Unit not found"*;
- self-heal would report failure to recover;
- the **fail-closed gate would refuse tool use** while amem is in fact perfectly
  healthy.

This is exactly the **C13 defect class** already recorded in the register: a
restart helper that targeted podman-compose container names which had been dead
since the quadlet migration, and would have silently done nothing. A stale
restart path is *worse* than no restart path, because the gate trusts it.

**Required, in the same change as the deploy** (not after):

1. `agent-memory-restart.sh`: `UNITS="amem.service"`.
2. `agent-memory-gate.sh:154`: the human-facing `systemctl --user status` /
   `podman logs` hint → `amem.service` and `journalctl --user -u amem`.
3. Any `podman logs agent-memory-rest` advice is now wrong: the process is
   native, so its output is in the user journal, not podman's.
4. **Verify by actually stopping the service and watching self-heal bring it
   back** — do not verify by reading the script. The whole point of C13 is that
   the script *reads* fine.

## K2. What does NOT break (checked, so nobody re-checks)

- **The hooks do not read `/v1/health`.** `agent-memory-pre.sh:88-107` probes by
  calling `/v1/memory/workspace/search` and classifies on the HTTP status code.
  So the **enriched health body cannot break the gate** — which matters, because
  the body changed shape in R13.
- The write and ledger hooks POST to `/v1/memory/workspace/insights` (`:68`,
  `:74`) — unchanged routes.
- `pi` uses `AGENT_MEMORY_URL=http://10.10.10.217:7420` (REST), **not** the MCP
  port. Nothing consumed `:7421`, which is why the two-store defect was latent.
- The route set is unchanged: `/v1/*` and `/mcp` both still exist, just on one
  listener now.

## K3. Port 7421 disappears — and `pi`'s prompt still documents it as live

`/root/.pi/agent/prompts/memory.md:43-44` advertises:

```
| MCP | `http://host.containers.internal:7421/mcp` |
| MCP (cross-network) | `http://10.10.10.217:7421/mcp` |
```

After the cutover the MCP surface is on **`:7420/mcp`**, and `:7421` is gone.
The prompt is then *wrong in the direction that misleads*: a reader would try
`:7421` and conclude amem has no MCP. Update those two rows to `:7420/mcp`.

This is the same defect class as the stale `chromecast-tv-mirror/AGENTS.md`
claim (register D3) and the stale spec `Status` fields (C6): a document that
keeps asserting a topology that no longer exists.

## K4. Ordering: the old units must be retired, or both will try to bind :7420

The new `amem.service` and the old `agent-memory-rest.service` both bind
**7420**. If the old one is still enabled and starts first (or `Restart=always`
revives it), the new one fails to bind and — because it also has
`Restart=always` — loops.

The safe order is **stop → disable → remove the unit files → daemon-reload →
install the new unit → enable --now**. `systemctl --user disable` alone is not
enough: the old unit file must be *removed* from
`~/.local/share/systemd/user/`, or a later `default.target` start can bring it
back and re-collide.

Note the units live in `~/.local/share/systemd/user/` deliberately (below the
quadlet generator in search precedence — see `lnx-native-migration-caveats.md`
C12), so a plain copy into `~/.config/systemd/user/` would *shadow* rather than
replace and change the precedence story. Keep them where they are.

## K5. redb is single-writer: there is no overlap window

The old service holds the store lock on
`~/.local/share/amem/data/rest/agent-memory.redb`. The new binary **cannot**
open the same directory while the old one runs — it fails loudly (which is
correct, not a bug to retry). So the sequence genuinely is stop-then-start; you
cannot side-by-side them on one store. To rehearse without downtime, copy the
store and use a spare port (done during verification: port 7440 against a copy).

## K6. The retired store `data/mcp/` stays on disk

`~/.local/share/amem/data/mcp/` (1,589,248 bytes) is **not** pointed at by the
new unit and must **not** be deleted as part of this change (G8/N5). It was
measured to hold no unique knowledge, but deleting knowledge-adjacent data is a
knowledge-preservation-gated operation, not a deploy step. Remove it later,
deliberately, with the pre/post checks in `KNOWLEDGE-PRESERVATION.md`.

## K7. `Linger=yes` is the load-bearing prerequisite for boot-start

Already confirmed for `mvcorrea`. Without it a user unit does not start until
login. The new unit carries `WantedBy=default.target`, and `enable` writes a
**persistent** symlink into `~/.config/systemd/user/default.target.wants/`
(verified by test in `lnx-native-migration-caveats.md`). Keep the enable step.

## K8. Verify with the enriched health body, not by "it replied"

Because the whole point of R13 is that liveness alone was insufficient, the
post-deploy check must assert **identity**, not just a 200:

```bash
curl -s http://10.10.10.217:7420/v1/health | python3 -m json.tool
```

Expect `service: "amem"`, `mounts.rest`/`mounts.mcp`, and
`store.data_dir` = `/home/mvcorrea/.local/share/amem/data/rest` with
`store.live_items` matching the real count (~444). A body that says
`status: ok` but shows the *wrong* `data_dir` is precisely the defect this
guards, so **compare the path**, do not merely look for `ok`.

Also confirm the startup identity line is present **without** setting any logger
variable (that was the R13a defect — the line existed and never emitted):

```bash
journalctl --user -u amem --since "-5 min" | grep 'amem listening'
```

## K9. The startup identity line goes to the journal, not a file

The unit does not set `StandardOutput`, so output goes to the user journal. Read
it with `journalctl --user -u amem`, not a log file. (The 47.5 MB
`consolidation.log` from the nightly cron is a *separate* artifact and still
lives at the data dir — see the log-rotation item.)

## K10. The consolidation cron keeps working, but its numbers change shape

The nightly cron POSTs `/v1/memory/consolidate` with `-d "{}"` — route and
semantics unchanged, and `rescore_importance` still defaults to **false**, so
the cron's behaviour is identical unless explicitly opted in. Note the response
now carries the Phase-1 report fields (`memories_rescored`,
`conflict_candidates_evaluated`, `conflict_candidates_capped`) — a log that
greps for a fixed field list may want updating, but nothing breaks.

## K11. `amem` is a new name on PATH — watch for shadowing

The binary installs to `~/.local/bin/amem`. There was **no** prior `amem` on
either host (checked), so there is nothing to shadow — but the old
`agent-memory-server` / `agent-memory-mcp` binaries remain in
`~/.local/bin/`. Leave them for rollback, and remember that
`~/.local/bin` precedes other PATH entries: after the cutover, running
`agent-memory-server` would start the **old** two-store-era binary. If that is
ever run by mistake it will fail to bind 7420 (the new service holds it) —
loudly, which is the desired failure.

## K12. Rollback

Reversible at every step, because nothing is deleted:

1. `systemctl --user stop amem.service && disable amem.service`
2. Restore `agent-memory-rest.service` + `agent-memory-mcp.service` from
   `~/.config/containers/systemd.retired/` history / the repo's git history
   (`d9fe2d6` deletes them; `git show d9fe2d6^:deploy/systemd/agent-memory-rest.service`).
3. `daemon-reload && enable --now` the old pair.
4. The old binaries are still in `~/.local/bin/`.

The **repo** copies of the old units were deleted in `d9fe2d6`, so rollback on a
fresh clone needs git history — that is the one non-obvious rollback cost.
