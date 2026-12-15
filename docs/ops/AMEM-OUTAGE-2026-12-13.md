# AMEM-OUTAGE-2026-12-13 — the memory service stopped serving and took every agent's tools with it

**Status**: incident closed (service restored), causes recorded, spec-28 open for the durable fix.
**Author**: written the same day, from the measurements below; every number has the command that produced it.

## 1. What was observed, in order

| # | time (UTC) | observation | command |
|---|---|---|---|
| 1 | ~11:40 | Hermes tool calls began failing: `pre_tool_call plugin callback timed out` | the agent's own tool results |
| 2 | 11:41 | `agent-memory__health` → `TimeoutError: timed out`; TCP answered, requests did not | memory tool |
| 3 | 11:41 | `systemctl --user is-active amem.service` → **active**; journal silent since the 05:00 consolidation line | `systemctl`, `journalctl --user -u amem.service` |
| 4 | 11:46 | restart (consented): previous instance's accounting read **2d 39min 13s CPU, 5.8 GB RSS peak, 469 MB swap peak** over 3 weeks | `journalctl` stop lines |
| 5 | 11:47 | new instance: **99.9 %** of one core, 32 `tokio-rt-worker` threads idle, `wchan=0`, **0 bytes read**, 819 KB written, store **1.6 GB** | `ps -L`, `wchan`, `/proc/<pid>/io`, `du -sh` |
| 6 | 11:54 | port still refused (`000`), boot at 8+ min | `curl` |

## 2. The cause, in code

`crates/core/src/memory.rs:380-398` — `AgentMemory::new` rebuilds the in-memory HNSW index from every persisted vector:

```rust
let persisted_vectors = tokio::task::block_in_place(|| store.all_vectors())?;
```

`crates/server/src/main.rs:150-170` — the listener binds **last**:

```rust
let memory = construct_memory(...).await?;      // embeds, opens redb, rebuilds the index
let store_stats = memory.store_stats().await;
let state = AppState { .. };
let router = routes::build_router(state);
logging::log_identity(&addr, &store_stats);     // first log line, after the expensive part
let listener = tokio::net::TcpListener::bind(&addr).await?;
```

So the entire initialisation is downtime, and there is **no signal** during it: no log line, no port, no phase.

## 3. The chain of damage — the part that matters most

| step | what happened | why it was possible |
|---|---|---|
| 1 | amem stopped answering | index rebuild, single-threaded, before binding |
| 2 | the Hermes `pre_tool_call` hook queried it on every tool call and blocked | the hook has a 30 s probe budget and no fail-open path |
| 3 | every tool call of the agent failed with `pre_tool_call plugin callback timed out` | the hook sits on the critical path of **all** tools |
| 4 | the agent could still reason but could not act: no shell, no read, no edit | nothing in the system declared the dependency |

**A memory outage became a total work stoppage.** That is a topology defect, not a memory defect. The same shape would
appear with any service a hook probes synchronously: the failure of the dependency is amplified into the failure of
everything that touches it.

## 4. What was changed during the incident

1. **`~/.hermes/hooks/agent-memory-restart.sh` — rewritten** (consent-gated hook that restarts amem):
   - the probe is semantic: `curl -fsS -m 10`, requires a 2xx **and** a JSON body, and prints what it saw;
   - three attempts, 5 s apart, before believing the service is down;
   - after a restart, it waits up to 300 s of probing and reports the **real** elapsed time (the old one said "after
     300s" after 600 s — a report that lied about its own number);
   - on failure it names the last probe result and prints the exact journal command.
   - **The old probe was `curl -s -o /dev/null`, which exits 0 for a 404, a 500 and an empty body.** It reported a
     service that had been hung for two days of CPU as healthy. Fixed the same day.
2. **systemd drop-in** at the operator's instruction:
   `~/.config/systemd/user/amem.service.d/concept-graph.conf` → `Environment=AGENT_MEMORY_CONCEPT_GRAPH=false`.
   Rationale: its own `--help` says *"Set this off in production … the graph has no production reader"*, and
   `docs/ops/CONCEPT-GRAPH.md` C45 measured it at *1.3 GB, ~1.5 GB RSS, 9–12 min, for zero retrieval value*.
   Measured effect on boot: **not the main cost** — with the graph off, the boot was still 6 min 52 s and climbing.
   The index rebuild is the cost.

## 5. What is still open

- **spec-28** (this repository): bind first, `/health` with a phase, index rebuild in the background serving BM25,
  per-boot timing lines, `--concept-graph` default false, a canary outside the process.
- **The consumers' half** (outside this repository): the Hermes `pre_tool_call` hook must bound its probe and fail
  open. A memory lookup must never be able to stop a tool call. Owner: the Hermes gateway configuration.
- **The store's growth**: 1.6 GB with a boot that scales with it. Is the size the defect, or the rebuild-on-boot?
  That is Q4 of the review brief (`/projects/_tmp/amem-opus-20261213/brief.md`).
- **No test covers any of tonight's emergency changes.** The hook has no test; the drop-in has none. Both are recorded
  here so that they are not mistaken for verified work (Q8 of the review brief).

## 6. How to check this document's claims

```sh
systemctl --user status amem.service
journalctl --user -u amem.service --since "-1 day" --no-pager | grep -E "Consumed|Started"
sed -n '375,400p' crates/core/src/memory.rs
sed -n '145,175p' crates/server/src/main.rs
du -sh ~/.local/share/amem
bash ~/.hermes/hooks/agent-memory-restart.sh          # without --consent it only asks
```
