# amem on host — caveats, and the path off the container

**Status**: **CUTOVER DONE — 2026-09-20.** amem runs natively on host under
`~/.local`; the container is retired; no knowledge was lost (verified by
full-tree checksum comparison).
**Verified**: 2026-09-20, against the live host and the live service.
**Owner decisions (2026-09-20, verbatim):** *"about running directly on host
server, thats the way to go, use ~/.local/bin on host and slowly remove it from
the container (container is good when developing when the implementaion is
stable, it could run directly on the host server! of course we need to make sure
the knowledge also comes) not to loose what we learned so far!"* · *"also add
entry in systemd to always run amen as system starts!"* · *"we will do the
development in the container and copy the binary to the host server"* · *"its
mandatory not to loose any knowledge from the memory!"* · *"move everything to
~/.local premisses (65 GB is far than enough) and keep everything together"*

The container was the right shape while the implementation was churning. The
implementation is stable (test suite green, gate met), so amem now runs native
under `~/.local`, started at boot by systemd, with the container kept as
rollback.

## Final layout (everything together under `~/.local`)

```
~/.local/
├── bin/agent-memory-server, agent-memory-mcp      binaries
├── share/systemd/user/*.service                   units (enabled at boot)
├── share/amem/data/{rest,mcp,models}              LIVE store  (1.2 GB)
├── share/amem/backups/                            2 verified snapshots (2.3 GB)
├── share/amem/scratch/                            rehearsal copy (1.2 GB)
└── state/amem/                                    state

~/.config/systemd/user/default.target.wants/       boot symlinks -> the units
~/.config/containers/systemd.retired/              retired quadlet definitions
~/podman/PROJECTS/.../agent-memory/data/           FROZEN pre-move replica (rollback)
```

The live store is on the **root** volume (64 GB free), not the larger `/podman`
volume — accepted deliberately by the owner.

## Boot-start (verified by test, not by inspection)

Two things, both confirmed on the host:

1. **`Linger=yes`** for `mvcorrea` — `loginctl show-user mvcorrea`.
2. **`enable`** created persistent symlinks in
   `~/.config/systemd/user/default.target.wants/` pointing at the units in
   `~/.local/share/systemd/user/`. These live in `~/.config` (not `/run`), so
   they survive a reboot — unlike the container's, which the quadlet generator
   regenerated each boot.

`systemctl --user is-enabled agent-memory-rest.service` → `enabled`.

**The boot path was tested end to end on 2026-09-20:**

```bash
systemctl --user stop agent-memory-rest.service agent-memory-mcp.service
#   -> inactive / inactive, health 000
systemctl --user start default.target          # what systemd does at boot
#   -> active / active, health 200 (after ~14s: the graph load)
```

Starting `default.target` is precisely what a lingering user manager does at
boot, so this verifies the wiring rather than merely describing it. Note that a
first attempt was a **weak proxy** — starting `default.target` while the
services were already active proves nothing; the check is only meaningful after
stopping them first.

After the cycle: `hermes hooks doctor` healthy, knowledge intact (437 items, same
top item), and a fresh session's ledger record landed in the store — the whole
read/write loop works through the native service after a restart.

## Both services are native

```
7420  agent-memory-server   pid 1031658   data: ~/.local/share/amem/data/rest
7421  agent-memory-mcp      pid 1031659   data: ~/.local/share/amem/data/mcp
```

Both listen as ordinary host processes (previously via *rootlessport* for the
containers).

**Do not conflate the two MCPs.** The Hermes agent-memory integration is a
separate Python bridge (`/root/.hermes/hooks/agent-memory-mcp.py`, wired in
`config.yaml`); it is *not* the `agent-memory-mcp` binary on 7421.

---

## Caveats — kept as the record of what was non-trivial

### C1. The knowledge must move, and most of it is not in redb

The store is not one file. Measured on host:

| artifact | size | note |
|---|---|---|
| `data/rest/agent-memory.redb` | 8.9 MB | items + indices |
| `data/rest/concept-graph.json` | **1.1 GB** | the concept graph |
| `data/rest/fulltext/` | dir | tantivy index |
| `data/rest/llm-config.json` | 258 B | model endpoint config |
| `data/mcp/` | parallel store | MCP's own redb + fulltext |

A migration that copies only `agent-memory.redb` silently discards the 1.1 GB
concept graph and the fulltext index — retrieval quality drops and nothing
errors. **The unit of migration is the whole data directory, not the database
file.** `data/rest` and `data/mcp` are separate stores and both must move.

### C2. redb is single-writer — there is no "both running" phase

redb takes an exclusive file lock. Two processes cannot serve the same data
directory: the second fails to open it. So this is **not** a rolling cutover
with both live. The sequence must be: stop the container → confirm the lock is
released → start the native service on the same data directory → verify. Any
plan that assumes an overlap window is wrong, and a stuck container holding the
lock produces a "database already open" error that looks like corruption.

**Corollary, observed live 2026-09-20:** the native binary *was* run safely
against a **copy** of the data on a scratch port while the container kept
serving production — because it used a different directory, not because two
writers shared one. That is the only safe way to rehearse.

### C11. Two ports are already occupied

`7420` (REST) and `7421` (MCP) are both held by *rootlessport* for the running
containers. A native rehearsal must therefore bind a free port (7430 was used).
A `404` from `/v1/health` means wrong route or port — not a broken binary.

### C12. Unit install location decides whether the cutover is safe or accidental

A user unit at `~/.config/systemd/user/agent-memory-rest.service` **overrides**
the quadlet-generated unit. Observed live: `FragmentPath` flips immediately,
while the already-running container process is unaffected. The definition
becomes native while production is still the container, so a later routine
`systemctl --user restart` would start the native service with no deliberate
cutover.

**The fix — install to `~/.local/share/systemd/user/` instead.** Search-path
precedence (earlier wins), measured with `systemd-analyze --user unit-paths`:

```
 5  ~/.config/systemd/user              <- would shadow the container
 9  /run/user/1000/systemd/generator    <- the container's quadlet units
10  ~/.local/share/systemd/user         <- loses to the generator
```

Because the `~/.local` path sits **below** the generator, units there do not
shadow the container: verified after install that `FragmentPath` still resolves
to the generator. They stay inert until the quadlet `.container` files are
removed, which makes the cutover explicit. This also satisfies the user's
preference to keep everything under `~/.local`. See `deploy/systemd/README.md`.

### C14. Everything amem-owned lives under `~/.local`, except the live data

Per the user's instruction to keep things under `~/.local`, these were moved
there on 2026-09-20: binaries (`~/.local/bin/`), the verified backup
(`~/.local/share/amem/backups/`), the rehearsal copy
(`~/.local/share/amem/scratch/`), and the units
(`~/.local/share/systemd/user/`). The backup was **re-verified after the move**
— 49/49 checksums OK — because a move is a filesystem operation worth confirming.

The **live data directory** (`~/podman/PROJECTS/on-research/experiments/
agent-memory/data/`) is the exception, and deliberately so: the running container
bind-mounts it (`Volume=/podman/.../data:/data`). Moving it would break the
mount. Relocating it is a separate step, after the container is retired.

### C13. Boot-start prerequisites are already satisfied

`mvcorrea` has `Linger=yes` and the existing units use
`[Install] WantedBy=default.target`, so a native unit with the same `[Install]`
section starts at boot with no login. Verified with
`loginctl show-user mvcorrea`. Nothing new needs enabling at the system level.

### C3. Build in the container, copy the binary — settled policy

**User directive (2026-09-20, verbatim):** *"we will do the development in the
container and copy the binary to the host server"*.

This is the chosen workflow, and it is proven to work:

- host has **no** Rust toolchain — `~/.cargo` exists but is empty (no cargo, no
  rustc, no `~/.rustup/toolchains`), and `cargo` is not on PATH.
- `cc` and `gcc` **are** present (`/usr/bin/cc`, `/usr/bin/gcc`), so a toolchain
  *could* be installed there — but that is not the plan.
- Host is `x86_64`, Debian *forky/sid*, glibc **2.42**, 125 GB RAM (103 GB
  available), 32 CPUs, 68 GB free on `/`.

**Rehearsed and confirmed 2026-09-20:** the container-built binary was copied to
`~/.local/bin/` on host and ran natively against a copy of the data — health 200,
listening, 1.6 GB RSS with the concept graph loaded, and item parity with the
container. See the C4 table for the compatibility numbers.

### C4. glibc skew — measured, and in our favour

Three different glibcs are in play, and the direction matters:

| system | glibc |
|---|---|
| host (host, Debian forky/sid) | **2.42** |
| this dev container (Debian 13 trixie) | **2.41** |
| the *currently deployed* container image (Debian 12 bookworm) | **2.36** |

glibc is backward-compatible: a binary linked against an **older** glibc runs on
a **newer** one, never the reverse. Since 2.41 < 2.42, a release binary built in
this container **will** run on host. No builder re-architecture is needed for the
common case.

**Verified on the real artifact (2026-09-20).** Built with
`cargo build --release -p agent-memory-server -p agent-memory-mcp` and inspected:

| check | result |
|---|---|
| `target/release/agent-memory-server` | 44,194,720 bytes, ELF x86-64 PIE |
| `target/release/agent-memory-mcp` | 46,312,768 bytes |
| highest GLIBC symbol required | **GLIBC_2.34** |
| host provides | **GLIBC_2.42** |

2.34 <= 2.42, so the artifacts are compatible. This is measured, not inferred.

Two cautions that remain real:
- Re-measure with `ldd --version | head -1` on both sides before shipping, and
  do not assume the relationship holds after either side is upgraded. If this
  container ever moves *ahead* of host, the copied binary breaks with a
  version-not-found error and must be built on host instead.
- The deployed **2.36** image is the strictest of the three; a binary that runs
  on host (2.42) would **not** necessarily run inside that older image. So
  native install and container image are not interchangeable artifacts.

This workspace links **rustls, not OpenSSL** (a deliberate, load-bearing
choice), so there is no libssl runtime dependency to satisfy on either side.

### C5. `~/.local/bin` on host already has 24 entries — do not clobber

It holds live tools (`herdr`, `espeak-ng`, `adafruit-nrfutil`, an `env` file).
Install alongside, never overwrite an unrelated name.

### C6. The nightly cron currently writes a 47.5 MB log per run

`0 3 * * *` POSTs `/v1/memory/consolidate -d "{}"` and redirects the response to
`consolidation.log`, which is now **47,526,948 bytes for a single run** — nearly
all of it `conflict_plans` for pairs later discarded. The last run reported
`conflicts_detected 69`, `conflicts_false_positive 67`, `llm_calls_made 69`,
`plans_merged 0`. Whatever the deployment shape, this log needs rotation before
it fills the disk (`/` is at **76%**, 68 GB free).

### C7. The deployed binary predates the current code

`localhost/agent-memory:latest` is ~4 weeks old; its consolidation response has
no `memories_rescored` field. So the committed re-scoring work is **not live**,
and would stay dormant even once deployed because `rescore_importance` defaults
to `false` and the cron sends `{}`. Deploying the binary and updating the cron
are **two separate steps** — doing only the first changes nothing observable.

### C8. Hooks are independent of this migration — verified

No amem hook (`pre_llm_call`, `pre_tool_call`, `post_tool_call`,
`on_session_end`) reads any field added by the recent consolidation work. They
speak only to `/v1/health`, `/v1/memory/<topic>/search`, and
`/v1/memory/<topic>/insights`. So the hook chain keeps working across the
container→native switch provided the service still answers on port **7420** —
which is the one interface the migration must preserve exactly.

### C9. Two known leaks in the current wiring

- **Stale `.query` files.** `agent-memory-write.sh` removes the per-task
  `.query` only after a *successful* POST, so a failed save leaves the file
  behind forever. Two dead-session files were found and removed on 2026-09-20.
- **No log rotation** anywhere in the amem path (see C6).

### C10. Port and bind address are load-bearing

The rest unit runs with `AGENT_MEMORY_BIND_ADDR=0.0.0.0` and
`AGENT_MEMORY_BIND_PORT=7420`, data dir `/data/rest`, and
`FASTEMBED_CACHE_DIR=/data/models` (the ONNX model cache — a re-download if
lost). A native unit must set the same values, with the data paths rewritten to
their host locations, or the hooks will fail closed and block every task.

---

## Target shape

```
host (~/.local/bin/agent-memory-server)
  ├─ ~/.local/bin/agent-memory-server      native binary
  ├─ ~/.local/bin/agent-memory-mcp         native binary
  ├─ <data dir>/rest/{agent-memory.redb, concept-graph.json, fulltext/}
  ├─ <data dir>/mcp/{...}
  └─ systemd --user unit (replaces the podman quadlet)
       AGENT_MEMORY_BIND_ADDR=0.0.0.0  AGENT_MEMORY_BIND_PORT=7420
       AGENT_MEMORY_DATA_DIR=<data dir>/rest
       FASTEMBED_CACHE_DIR=<data dir>/models
```

## Sequence (no step skipped, no step combined)

1. **Baseline the knowledge.** Record the data-dir inventory + sizes and an item
   count from the live API. This is the "what we must not lose" reference.
2. **Back up the whole data directory** (not just the redb file). Verify the
   backup by size and item count.
3. **Build the binary**, and only then check glibc compatibility both ways (C4).
4. **Stop the container and confirm the redb lock is released** (C2). The
   service is unavailable between here and step 6 — accept that, do not try to
   overlap.
5. **Install to `~/.local/bin`** alongside the existing tools (C5).
6. **Start the native unit on the same data directory** and verify: health,
   an item count matching step 1, and a search returning the same results.
7. **Only then** update the cron (C7) and add log rotation (C6).
8. **Keep the container image** for a while — do not delete it. Removal is the
   last step, after the native service has run clean for a reasonable period.

## What must be true before the container is removed

- The native service has served the hooks for several days with no failed gate.
- Item count and a spot-check search match the step-1 baseline.
- The container image still exists as a rollback.

## Not covered here

Scheduler/trigger design for consolidation is separate work. This document is
about **where** amem runs and **how the knowledge moves safely**.
