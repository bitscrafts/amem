# amem — spec-28: the service states its phase, serves before it is expensive, and cannot take the fleet down
#: depends=- status=pending block=-

- **Project**: `/projects/amem`
- **Priority**: **an outage was invisible until it was a total work stoppage.** On 2026-12-13 the service stopped
  serving and nothing said why: `systemctl` reported `active`, the journal was silent, the port refused connections,
  and every agent that touches amem through a hook lost **all** of its tools. That last part is the reason this spec
  exists: a memory service must not be able to stop work, only to degrade it.
- **Status**: READY TO DISPATCH (authored 2026-12-13)
- **Source**: `docs/ops/AMEM-OUTAGE-2026-12-13.md` (the measured incident), plus the code paths named below.

## What actually happens today, measured

1. **The expensive work runs before the cheap work.** `AgentMemory::new` rebuilds the in-memory HNSW index from
   `store.all_vectors()` (`crates/core/src/memory.rs:380-398`), and `crates/server/src/main.rs:150-170` binds the
   listener **after** `construct_memory`, `store_stats`, `build_router` and `log_identity`. Boot on a 1.6 GB store:
   **>8 min at 99.9 % of one core, port closed, zero log lines**. Disabling the concept graph did not fix it
   (6 min 52 s and still climbing at the time of writing), so the rebuild — not the graph — is the cost.
2. **Boot is silent.** The first log line comes after the expensive part, so a nine-minute boot is indistinguishable
   from a hung process. It was treated as one, three times in one night.
3. **The dependency posture turns an outage into a stoppage.** Consumers probe amem on the critical path of their own
   work. The Hermes `pre_tool_call` hook queries it on every tool call and blocks; when amem stopped answering, every
   tool call of the agent failed with a timeout. The agent kept its model and lost its instruments.
4. **A default that contradicts its own documentation.** `--concept-graph` defaults to `true`, its help says *"Set this
   off in production … the graph has no production reader"*, and `docs/ops/CONCEPT-GRAPH.md` records C45 as *1.3 GB,
   ~1.5 GB RSS, 9–12 min, for zero retrieval value*.

## Requirements

- **R1 — bind first.** The listener binds before `construct_memory`; `/health` answers at every moment of the process's
  life with `{"phase":"booting|index:rebuild|ready","boot_s":N,"items":N,"mode":"bm25|hybrid","ok":bool}`. `ok` is true
  when the service can answer a real query, not when the process started.
- **R2 — degrade, do not refuse.** While the index rebuilds, searches are answered in `mode:"bm25"`. That mode already
  exists in the code's own comment (*"without this, retrieval silently degrades to BM25-only after every process
  restart"*); it is simply not served in time today. `ready` means the index finished and `mode:"hybrid"`.
- **R3 — every boot is a number, and so is every minute of a rebuild.** One log line per startup phase with its
  duration and the item count; **progress during the index rebuild at most every two seconds** (done/total/percent/
  elapsed), because the rebuild is legitimate work that takes minutes and the operator must be able to tell it from a
  hang; and a summary line at the end. A boot past its budget logs at WARN naming the slow phase. The value is not
  today's number; it is that the number exists on every boot, so the growth curve is visible before the outage.
  **The rebuild is not skipped** — it exists so semantic search survives a restart, and silencing necessary work is
  the opposite of instrumenting it.
- **R4 — the default matches the help.** `--concept-graph` defaults to `false`. The deployment should not need a
  systemd drop-in to get what the binary already recommends.
- **R5 — the memory lookup leaves the critical path of its consumers.** Every consumer that currently blocks on amem in
  order to do its own job either (a) bounds its probe to a fraction of its own budget and fails open, or (b) looks up
  asynchronously after the work it is doing. This spec owns the *service's* half: a cheap `HEAD`/`GET /health` that
  answers in milliseconds even while booting, so a consumer's bounded probe can succeed with a phase instead of timing
  out.
- **R6 — a canary outside the process.** `deploy/canary.sh` asks one real question on a timer, writes one line per
  attempt, and fails after **three consecutive** semantic failures. A 4xx, a 5xx, an empty body or a non-JSON body is a
  failure. It never runs inside an agent's tool path.

## Exit criteria

- [ ] `cargo test -p agent-memory-server --lib health` — one test per phase (`booting`, `index:rebuild`, `ready`), each asserting the keys of R1.
- [ ] `cargo test -p agent-memory-core --lib` — the existing index tests still pass, proving R2 did not change retrieval.
- [ ] `cargo clippy --all-targets -- -D warnings`
- [ ] `cargo fmt --all --check`
- [ ] `deploy/canary.sh --once` exits 0 against a live service, non-zero against a stopped one, and non-zero against a service answering 404 — the near-miss control, without which the canary is decoration.

## Guardrails

- Do NOT skip the index rebuild. R2 makes the degraded state **declared**, not permanent.
- Do NOT widen the canary's tolerance to get a green. A probe that accepts any HTTP response is the defect this spec
  was written after: the Hermes hook used `curl -s -o /dev/null` and reported a hung service as healthy.
- Do NOT turn off the entity graph (`--entity-graph`): it has a routed reader (`GET /v1/memory/:topic/graph-context`).
  Only the *concept* graph is unrouted.
- Do NOT change the store format in this spec. Growing from 1.6 GB is a separate question (`Q4` of the review brief),
  and mixing a format change into a serving change makes both unmeasurable.
