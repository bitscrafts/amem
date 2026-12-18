# QUEUE-MASTER — amem

**Rule**: every row has an id, a state, a criterion and an evidence path. State lives in the row, never in the id.
Prefixes: `DEF` (a defect in what exists), `NEED` (something that does not exist yet), `OPS` (tooling, gates, records),
`RUN` (one dispatch). Numbers are never reused. The order of this file is the order of work.

**Why this file exists** (operator, 2026-12-13): **«ponha os topicos em uma queue! quero tudo implementado e testado!»**

Source of the rows: `specs/28`, `specs/29`, `specs/30`, and the four reviews of 2026-12-13 under
`/projects/_tmp/amem-opus-20261213/` (run2 graph+scratch, run3 boot, run4 operability).

---

## In flight

| id | what | state | criterion | evidence |
|---|---|---|---|---|

## Next, in order

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **NEED-001** | **Serve while building** (spec-29 item 1): listener first, rebuild on a background thread, `/health` `vector_index: building\|ready`, BM25 answers during the build; the two races closed (lost writes on swap; codebook published before its data); consolidation refuses during a build. | ready to dispatch | `/health` in <20 s on the real store; a search during `building` returns BM25 results; a test per race | spec-29 R1.1–R1.4 |
| **NEED-005** | (progress 00:18:02Z) **Code written, compiling green, tests running.** `crates/core/src/entity_graph_nav.rs` — `node_view` (404 vs empty neighbourhood kept distinct), `shortest_path` (BFS, bounded by hops AND by visited nodes, `truncated` separated from `not found`), `topics` (derived from item-key prefixes, and the response says so). Wired through the `MemoryService` trait (default `Unsupported` + explicit bridge in `impl MemoryService for AgentMemory` — without the bridge the routes would have tested the default). Routes `/v1/graph/node/:name`, `/v1/graph/path`, `/v1/graph/topics` behind the `entity-graph` feature seam; `ApiError::NotFound` added and mapped to 404. `cargo check -p agent-memory-server --features entity-graph` = rc 0. STILL OPEN: the 7 unit tests must pass, the CLI (`amem graph …`) is not written, and the recorded walk-through does not exist — the spec's R5 acceptance is not met until the operator can walk it himself. | **CLOSED 2026-12-15** — routes and CLI live; walk recorded in `_tmp/spec31-walk-20261215T093246Z.md` (170 topics · `node Gate` · `path Gate→pidag→03-multi-project-workspace`, 2 hops · unknown entity → 404). Unit tests 11/11 (nav 7 + scope 4), route tests 9/9. What remains of R5 is only the operator's own repetition, and the commands are in that file. |
| **DEF-003** | `GET /v1/memory/{topic}/graph-context` accepts `:topic` and **does not use it** — the graph is corpus-wide, so a per-topic question cannot be answered. | **CLOSED 2026-12-15** — `scope=all|topic` on the LIVE service; `scope=bogus` → 400 (it answered 200 while `:topic` was ignored); `topic` and the applied scope are echoed in the body; 9/9 route tests. | route tests per mode (scoped/unscoped) once a topic index exists | `crates/server/src/routes/graph_context.rs:13-15` |
| **NEED-002** | **Topic index** (G5): `TopicIndex` with scoped and unscoped modes and bridges; the Hermes hook sends a real topic (project or cwd) or omits it to receive `topics_touched`. | open — E3 experiment first | E3 recorded; **re-judged in both orders against the +0.50 bar** | run4 Q2/G5 |
| **NEED-003** | **Maintenance runner** (G4): lease, idle gate, `MAINT_JOBS`, resume-on-boot; compression/refit, re-index, graph rebuild and re-order run in the idle hours and **prove they ran**. | open | an interrupted job resumes from its cursor (test); coverage rises overnight with no 5xx and no hook p95 regression | run4 Q3/G4 |
| **NEED-006** | **Codebase indexing as an amem feature** (operator, 2026-12-13: *«outra coisa importante para ser registada é a indexação de codebases! … graphify, e outros, isso poderia ser uma feature do amem!»*; and his standing decision of 2026-12-02: *«inclusive o uso no amem! grafo no grafo :)"»* — the code graph is stored **in amem** as items + relations so that ANY session asks *"what does this change touch?"* through `mcp__agent_memory__graph/search`, with node and trail uninstalled). Research already paid for: graphify indexes `demo-repo` in **4 s → 7 781 nodes / 16 487 edges** and models the variant relation (`case_of`), which is the shape and the performance bar. | **open — the biggest missing capability, and it is blocked by spec-30's own parking list** | (a) `amem index <path>` in the **binary**, Rust, no node/python runtime — a product capability, not a script; (b) file, symbol, `calls`, `contains`, `imports`, `case_of` stored as items + **typed relations** in the store; (c) **incremental**: a re-index touches only files whose hash changed, and it runs in the idle window from NEED-003; (d) one question answered from amem alone, with graphify and node uninstalled: *"what does this change touch?"* for a real diff; (e) index of `demo-repo` within **2× of demo-repo's measured 1 022 ms** (575 files, `defs 4052 / edges 11524`, `reparsed:0` warm — measured today, better than graphify's 4 s), counts reconciled on the same tree the same day, and the reference implementation for all five verbs is `demo-repo graph build\|grep\|skeleton\|callers\|blast`, proven working on this tree | operator decision 2026-12-02 (`amem-hosts-the-code-graph`, `demo-repo-blast-radius-is-a-feature`); graphify measurement in that record; `crates/core/src/relations` |
| **NEED-007** | **Incremental update of a codebase subgraph** (operator, 2026-12-13: *«esse subgrafo de uma codebase deve poder ser atualizado!»*). The update unit is the **file**, and the whole design turns on one decision: **a node's identity is `repo:path::symbol_path`** — never a line number and never a content hash. Lines and hashes are attributes, so an edit moves them without orphaning every edge that points at the node. Same for edges: an edge is owned by the file that declares it, so re-extracting that file replaces exactly its edges and nothing else. | **open — same priority as NEED-006, and it is the acceptance that makes it a feature rather than a dump** | (a) touch one file → only that file is re-extracted (count the parses, print them); (b) **inbound edges from untouched files survive** — the test edits one function body and asserts a call from another file still resolves; (c) a deleted file's nodes **and its owned edges disappear**, and nothing dangles; (d) a renamed symbol removes the old node and adds the new one, with the rename visible as one edge, not a ghost; (e) after N single-file updates the graph equals a full re-index **byte for byte** (the parity test, same shape as DEF-005); (f) a file change is picked up by hash **or** mtime — and the test proves the hash path, because mtime lies after a checkout | operator, 2026-12-13; NEED-006; `crates/demo-repo-graph/src/blast.rs:34-112` (the site/def shape demo-repo already models) |
| **NEED-008** | **The code graph refreshes on a commit — through a queue, never synchronously** (operator, 2026-12-13: *«também podemos pensar no grafo do codebase ser atualizado quando de um commit, o que acha?»*). A commit is not the unit of change of a working tree: a rebase makes twenty commits in two seconds and `git checkout` swaps hundreds of files without one, so a synchronous `post-commit` indexer turns a rebase into a storm — and one of those runs will collide with a boot. The hook therefore **enqueues** (`path, hash`, idempotent) and the maintenance job from NEED-003 **drains** it, re-hashing each path and skipping what is already indexed. | **open — depends on NEED-006/007; the queue is cheap, the discipline is the feature** | (a) `post-commit` enqueues the changed paths and **exits 0 unconditionally** — the index is derived data and must never fail or block a commit (a rule that blocks the user's gesture is a breakdown); (b) `post-merge` / `post-checkout` enqueue the diff between the two trees, however large, because it is a queue; (c) the drain indexes the **working tree**, not HEAD — an agent reads files on disk, so an index built from committed content describes a version nobody is looking at; (d) a duplicate enqueue costs nothing (hash check), proven by a test that enqueues the same path three times; (e) an idle sweep catches anything the hooks missed, and a row records when the graph was last reconciled with the tree; (f) the whole path is measured against demo-repo's bar: a one-file commit must add **no perceptible cost** to the commit (time the hook) | operator, 2026-12-13; NEED-006/007; `demo-repo graph build` measured 2026-12-13: 575 files / 1 022 ms / `reparsed:0` warm |
| **NEED-004** | **Persist the index** (spec-29 item 2): `file_dump`/`load_hnsw`, bound to this store by path + an id in `META`, reconciled by a hash of the 40 k keys; dump written to a temp name and renamed. | open | a restart reaches `ready` in <30 s with a valid dump; a mismatched dump triggers the background build instead | spec-29 R2.1–R2.4 |
| **DEF-007** | **The tree does not pass its own lint gate.** Measured 2026-12-13 on the working tree: `cargo clippy -p agent-memory-core --all-targets` reports **5 findings** — `unused import: crate::consolidate::HashMap`, `fn fnv1a_hex is never used`, `very complex type used`, `fn item is never used`, `fn plan is never used`. The gate was falsified the same day and it *does* see a planted defect; what it cannot do is go green on this tree. | **CLOSED 2026-12-15** — `cargo xtask lint` reports `verdict OK findings=0` (counted from `--message-format=json`) in consecutive gate runs. Honestly recorded: the tree was also red on `fmt` (8 hunks, 2 files) and on dead code (`construct_memory`, 34 lines), which the gate refused on separately — both fixed in the same pass, neither waived. | zero findings from `cargo xtask lint`, then `cargo xtask falsify` prints `tree clean` for both cases | `cargo clippy -p agent-memory-core --all-targets`, 2026-12-13; `xtask/src/falsify.rs` |
| **DEF-008** | **The core crate's integration tests do not compile.** `cargo test -p agent-memory-core --features entity-graph` stops with `E0560: struct ConsolidateOptions has no field named disable_llm`, and a grep finds **23 occurrences across 8 test files** (`integration_consolidate` 5, `integration_infer_types` 6, `integration_evict` 4, `integration_validation_failure` 3, …) — left behind when the field was removed from the struct. Consequence: **no integration test of this crate can run**, so `cargo xtask test` cannot pass, so the gate cannot go green. Found 2026-12-14T00:25Z while trying to run a new unit test; the failing files are not ones this session touched. | **CLOSED 2026-12-15, with the diagnosis corrected.** The field was never removed: `ConsolidateOptions::disable_llm` is `#[cfg(feature = "llm")]`, so `--features entity-graph` cannot compile any test that sets it — which is what `E0560` was saying. The earlier repair deleted the 20 `disable_llm: true` lines, i.e. made the command compile by deleting the coverage. Lines restored; the eight `llm`-dependent test targets now declare `required-features = ["llm"]`, so they are simply not built when `llm` is off and the gate (`--all-features`) still runs them. The row's `grep → 0` criterion is WITHDRAWN as self-contradictory (it counts uses of a live field); see the 2026-12-15 note. | zero occurrences of `disable_llm` under `crates/core/tests`; `cargo test -p agent-memory-core --features entity-graph` compiles and runs | `grep -rn disable_llm crates/core/tests \| wc -l` → 23, 2026-12-14 |
| **DEF-004** | Ledger rows are stored but not embedded, indexed, paired or folded into Global retrieval (run2 P2). | open — **operator decision required** | knowledge-only vector count; consolidation counters on the first night | run2 P2 |
| **DEF-005** | Incremental `graph-merge` is not proven equal to a full rebuild; the multimap clearing defect stands. | open | an `incremental == rebuild` parity test | run4 G3 |

## Records and housekeeping

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **OPS-001** | Canary over `graph-context`: red on 404, on an empty body, and on a body without entities. | open | `deploy/canary.sh --once` exits non-zero against each of the three near-misses | spec-28 R6 |
| **OPS-002** | `/v1/status?since=24h` over `EVENTS`, with per-lane latency (BM25 / vector / entity-graph). | open | status shows 24 h of jobs and the three lanes | run4 G6 |
| **OPS-003** | Archive `scratch/` (1 077 MB `concept-graph.json` + 87 MB model cache) with checksums before and after; nothing deleted. | open | checksums recorded; the service still serves | `docs/ops/KNOWLEDGE-PRESERVATION.md` |
| **OPS-006** | **The shared target directory serialises every Rust build in the workspace.** Measured 2026-12-13: a `cargo doc --no-deps -p efr32mg2x-xi` from an unrelated project held the lock for **22+ minutes**, and two `cargo xtask` invocations waited behind it — so the amem gate is only as available as the busiest other project. The gate cannot fix this; it must be visible. | open | `cargo xtask gate` prints how long it waited for the artifact lock when the wait exceeds a few seconds, so a slow gate is attributed to the right project instead of to amem | measured 2026-12-13T22:05Z (`ps`), `/projects/_cache/targets/debug/.cargo-lock` |
| **OPS-007** | The thread cap that stops the rebuild starving requests was a hand-made host drop-in; it is now versioned as `deploy/amem-index-threads.conf` with the measurement that justifies the number and the two commands that install and verify it. | **CLOSED 2026-12-13T23:48Z** | the file is in the repo; spec-29 R1.5 states the measurement (8 s timeout uncapped → 2.8–3.2 s capped, ~30 s more rebuild) | `deploy/amem-index-threads.conf`, `specs/29` R1.5 |
| **OPS-008** | **The amem watcher cried wolf and the alarm was believed.** `~/.hermes/scripts/amem-watch.sh` probed `search?q=health&k=1` with `-m 5` and called an empty answer "NOT SERVING"; it then measured the **process age** and printed it as "has been starting for 1278 min", and used the absence of `index rebuild: progress` lines as evidence of being stuck — lines a service that finished booting never emits. Measured at the same minute: `/v1/health` 200 and a real write 200 in 0.38 s. **Fixed 2026-12-14**: `/v1/health` (3 attempts) decides whether the service serves; `vector_index.phase` decides whether it is still booting; a failing data path is reported as a data-path fault; process age is only ever reported as process age. Same defect one layer down in `amem-write-watchdog.sh`, where a single failed POST led `booting()` to return "not booting" for a 21-hour-old healthy process and would have **restarted it** — health is now checked first there too. | **CLOSED 2026-12-14** — both scripts run against the live service: silent when healthy, and each refusal path exercised | `bash ~/.hermes/scripts/amem-watch.sh` → no output; `bash …/amem-write-watchdog.sh` → rc 0, no output | 2026-12-14T20:56Z, health 200 + write 200/0.38 s while the old script reported the service gone |
| **OPS-009** | **One alarm, 100+ times.** The expired-bypass line reprinted on every cron tick for as long as the bypass file existed — 100+ identical messages in one day. A channel that repeats itself is a channel the operator learns to ignore, which is where the real alarms end up. | **CLOSED 2026-12-14** — the expiry is announced once per bypass window (a marker recording that exact window was announced); a new bypass speaks again | two consecutive runs: the first prints the line, the second prints nothing | `bash ~/.hermes/scripts/amem-watch.sh` twice, 2026-12-14 |
| **OPS-004** | Fix the stale doc comment at `server/config.rs:236-239`; default `--concept-graph` to `false` so the deployment does not need a drop-in. | open | the help text and the code agree | spec-28 R4 |

## RUN-02 — a time-boxed autonomous batch (started 2026-12-13T21:58:56Z, deadline +2 h)

Operator: **«nos temos 2 horas antes do reset do ollama cloud, temos de aproveitar ao maximo, use uma queue, seja autonomo»**

Order is deliberate: each item is smaller and more certain than the next, so a slip in the later ones still leaves a
closed, proven item behind. Every item ends with **evidence** or is left **red and recorded** — never "probably done".

| # | item | what "done" means |
|---|---|---|
| 1 | **Falsify the gates** (lint, fmt, features) | plant a clippy warning and an unformatted line → each gate prints BLOCKED with a non-zero exit; restore → byte-identical and OK. A gate only ever seen printing OK is unproven |
| 2 | **NEED-001: serve while building** (spec-29 item 1) | listener before the rebuild; `/health` says `vector_index: building\|ready`; a search during the build returns BM25; the lost-write race closed by a journal replayed at the swap; consolidation refuses during a build; one test per claim |
| 3 | **Wire the gate into the repo** | `cargo xtask gate` documented in `AGENTS.md` with the marker step, so the next session does not have to rediscover it |

**Progress at 22:19:29Z** (recorded as it happened, so an interrupted session loses nothing):

| # | state | evidence |
|---|---|---|
| 1 | **DONE with one red recorded** (`cargo xtask falsify`: fmt proven end to end; lint proven SENSITIVE — it refused the planted defect naming the file — while the tree itself has 5 pre-existing warnings, DEF-007). Detail: — `cargo xtask falsify` plants an unused variable (lint) and an unformatted fn (fmt), requires the red to **name the planted file**, restores byte for byte (sha checked), requires clean after. Blocked only on the shared target lock | `xtask/src/falsify.rs` |
| 2 | **DONE and tested** — `cargo test -p agent-memory-core --test rebuild_races` = 3/3; `--test deferred_boot` = 1/1; `cargo check -p agent-memory-server --features entity-graph` = rc 0; deployment in flight (build → install → restart → measure seconds to `/health`). Detail: — race 1: a write journal opened before the snapshot and replayed after the swap (insert + remove journaled); race 2: `Inner.quantization` carries the codebook that encoded its entries, so `get_embedding` can no longer dequantise with a stranger; 3 tests in `crates/core/tests/rebuild_races.rs` (write survives AND is searchable; decode within MAE 0.02; empty rebuild closes the journal) | `crates/core/src/vector/hnsw_backend.rs`, `crates/core/tests/rebuild_races.rs` |
| 3 | **done** — `AGENTS.md` documents `cargo xtask gate`, the marker step, the falsify rule, and the workspace-edition trap | `AGENTS.md` |

**RUN-02 CLOSED — deployed and measured (2026-12-13T23:10Z).** The ordering fix is live:

```
23:01:39  restart
23:02:09  listening ............ port open in 23 s
23:02:09  index rebuild starts . 40 032 vectors, in the background
~23:08    rebuild done
23:10:15  canary GREEN ......... health + search + graph-context (5 entities)
          phase: building → ready, and it told the truth at every point
```

Before the same evening: the port was closed for the whole build — 326 s with the parallel insert, ~56 min serial.
**Downtime for a restart is now zero**: the index builds behind a serving listener.

New finding, measured and **fixed the same window**: the background insert saturated all 32 threads and a
`graph-context` call exceeded an 8 s client timeout at the peak. `parallel_insert` runs on Rayon's global pool, so the
cap is an environment variable, not code — a systemd drop-in `Environment=RAYON_NUM_THREADS=24`
(`~/.config/systemd/user/amem.service.d/index-threads.conf`). Measured after: `/health` in **1 s** from start, and
during the build `graph-context` answered **3.2 s · 2.9 s · 2.8 s**, all 200, where it previously timed out.


Two facts found while doing it, both recorded because they cost time: the shared target directory serialises every
Rust build in the workspace (OPS-006 — an unrelated `cargo doc` held it 22+ minutes), and `rustfmt` must be invoked with
the workspace edition (2024) or imports sort differently and `fmt --check` stays red after a "fix".

**22:50:52Z — NEED-001 (serve while building) is written, compile pending.** The ordering change the operator asked for
(«impossível esperar sempre ao arranque») is in the tree:

| what | where |
|---|---|
| `AgentMemory::new_deferring_rebuild() -> (Self, PendingIndexRebuild)` and `rebuild_index(pending)` | `crates/core/src/memory.rs` |
| `IndexPhase { Building, Ready }` + `index_phase()` on the trait (default `Ready`, so no test double changes) | `crates/core/src/memory.rs` |
| `begin_rebuild()` on the `VectorBackend` trait, called **before** the snapshot is read | `crates/core/src/vector/backend.rs` |
| `/v1/health` reports `vector_index.phase` | `crates/server/src/routes/health.rs` |
| `main.rs`: construct-deferred → bind → spawn(rebuild) → serve; a failed rebuild leaves the service UP in `building` | `crates/server/src/main.rs` |
| acceptance test: answers during the build, honest phase in both paths | `crates/core/tests/deferred_boot.rs` (written) |

Not yet claimed done: the compile has not reported, the test has not run, and `falsify` has not re-run after the split
of "gate sensitivity" from "tree cleanliness" (DEF-007 keeps the tree red).

## Closed today (with the evidence that closed them)

| id | what | evidence |
|---|---|---|
| **DEF-002** | `/health` reported capabilities from configuration, not from the store or the build: `entity_graph_enabled: true` while no graph existed in the binary ("a config flag with no effect is still worth showing"). | **CLOSED 2026-12-13T21:52Z** — the body now carries `entity_graph_available` (from `cfg!(feature)`) beside `entity_graph_enabled`, `entity_graph_serving` as their conjunction, and an `entity_graph_mismatch` naming the exact remedy when the build cannot honour the configuration. Test `health_reports_capability_not_configuration`: 5 passed, 0 failed |
| **DEF-001** | The graph was not compiled into the binary for **40 days** (`default = []`, no `entity-graph`; `grep -c graph-lane` → `0`), while the unit and `/health` said `entity_graph: true`. Last graph-bearing firing: `2026-11-03T03:49:24Z`; **4 667** firings since with `graph_chars=0`. | **CLOSED 2026-12-13T21:41:55Z** — binary rebuilt with `--features entity-graph` (`graph-lane=1`), deployed, restarted; canary GREEN with **5 entities**; the hook logged **`graph=6e/3r graph_chars=698`** on the first call after the restart — the first graph content in the prompt since 3 November |
| **RUN-01** | The planned restart that landed the compiled graph. | **CLOSED** — restart 21:35:59Z, index ready 21:41:55Z, four proofs recorded (`graph-lane=1`, `/health` 200, `graph-context` 5 entities, hook `graph=6e/3r`) |
| **DEF-000** | Index rebuild was silent: 39 645 vectors, no log line, indistinguishable from a hang. | phase logs + 2-second progress deployed; boot measured **326 s** |
| **DEF-006** | Index rebuild was single-threaded: 16.1 vectors/s, ~56 min projected. | `parallel_insert` deployed: **~121 vectors/s, 8–10×**, boot **326 s** |
| **OPS-000** | A cron restarted amem mid-rebuild (assumed a 13-second start): five boots, none finished. | all four restarters now refuse a young-or-progressing boot |
| **OPS-005** | The Hermes gate blocked every tool call while amem was down. | bypass (time-boxed, audited) + escalation 3 attempts → warn → fix → bypass |

### Session close — 23:46:28Z

**Deployed and verified on the live service:** start-up instrumentation; `parallel_insert` (16.1 → ~121 vectors/s, 326 s
rebuild); the `entity-graph` feature compiled in — now a DEFAULT feature, and the hook logs `graph=6e/3r
graph_chars=698`, the first graph content in the prompt since 2026-11-03; `/health` reporting capability instead of
configuration; **serve-while-building** (port open in 1–23 s, index behind it, `vector_index.phase` building → ready,
canary green in both states); the two rebuild races closed with tests (write journal opened before the snapshot, codebook
co-located with the data it encodes); `RAYON_NUM_THREADS=24` so the build leaves cores for the requests it is meant to
keep serving (graph-context 2.8–3.2 s during a build, where an uncapped build exceeded an 8 s client timeout).

**Gate:** `cargo xtask features|canary|gate|falsify` added; `features` green on both halves (manifest + deployed bytes);
`falsify` proved `fmt` end to end (planted → BLOCKED naming the file → restored byte-exact → clean). Last measurement
before this line was written: `cargo clippy -p agent-memory-core --all-targets` printed **no warnings**, so DEF-007 is
expected to close on the next `cargo xtask lint` — **the verdict had not returned when this session ended**, and it is
noted that way rather than assumed.

**Still open, in order:** NEED-005 (navigate the graph: node, neighbours, path, topics — demo-repo's `callers|grep|skeleton`
is the reference), DEF-003 (`:topic` used), NEED-006 (index codebases in the binary; bar 2× demo-repo's 1 022 ms / 575 files),
NEED-007 (incremental subgraph update; demo-repo already proves `reparsed:0`), NEED-008 (commit → queue → drain), NEED-003
(idle-hour maintenance), NEED-004 (persist the index), DEF-004, DEF-005, OPS-002/003/004/006.

**Uncommitted by design:** 19 untracked + 54 modified paths, most of them another session's in-progress work. Nothing was
committed this session: the gate had not returned a green verdict, and committing on a red gate is the rule this repo
wrote down after breaking it.

## 2026-12-15 — the gate goes green, and the graph is deployed and walkable

Every line below has a command behind it. The previous session died mid-flight at 21:12:58Z on 2026-12-14, having
measured `clippy findings=0` and launched a binary build it never saw finish; nothing was deployed and nothing was
committed.

**The gate, component by component** (`cargo xtask gate`; repo-side components green at 09:23Z, full green
including `canary` at 10:17:52Z, run on the tree as committed below):
`usage-check` OK · `lint` OK (`findings=0`, counted from `--message-format=json`) · `fmt` OK · `features` OK ·
`test` OK — **49 binaries / 512 passed** (default features) and **51 binaries / 533 passed** (`--all-features`) ·
`canary` OK after the deploy (health 200, `graph-context` 5 entities, `graph-topics` 170).

**Deployed** with `scripts/deploy-amem.sh`: at 09:28Z (`sha256 fa54400747548aad…`, backup
`amem.bak-20261215T092835Z`) and again at 10:27Z from a binary built AFTER the green gate (`sha256
4da54e4188435085…`, `build_time` 10:26:17Z, backup `amem.bak-20261215T102701Z`, port answered in 9 s).
Post-deploy: `phase=ready`, 42 097 items, `canary` OK, `scope=bogus` → 400, walk re-run green.

### Found and fixed while making it green

| id | what | why the old state was wrong |
|---|---|---|
| **DEF-009** | `crates/server/src/routes/graph_navigation.rs:6` — the module doc's fence held three `GET /v1/…` lines and was untagged, so rustdoc compiled them as Rust (`expected one of \`!\` or \`::\`, found \`/\``). | A doctest that cannot compile is a red test binary, and this one was invisible: `0 passed; 1 failed; 0.19s`. Fixed to `\`\`\`text`, the convention `routes/items.rs` already used. |
| **DEF-010** | `scripts/deploy-amem.sh` scp'd to the literal string `$HOME/.local/bin/amem.new` — `scp` does not run a shell, so the copy failed AFTER the live binary had been backed up. | The script could never have deployed. Home is now resolved once over ssh and used verbatim by both `ssh` and `scp`. |
| **DEF-011** | `crates/core/tests/deferred_boot.rs` used a fixed `_tmp/deferred-boot-<tag>` directory and wiped it at start. | Two instances of the suite (the gate plus any other run) shared one tantivy index and the loser died with `Fulltext(ErrorInThread("An index writer was killed"))` — read as a storage bug, was a test-fixture collision. Unique per run now. |
| **DEF-012** | Three assertions measured the machine rather than the code: `test_store_100_items_fast` (`elapsed < 10 s`), `test_commit_batching` (`commits <= 4`, arithmetic from "1.2–1.8 s per 100 stores"), and `integration_concept_graph_flag` (`f64` exact equality between two independently built HNSW indexes). `integration_persistence` additionally asserted an exact top-5 across a rebuild. | Measured: the same loop took 1.5 s idle and >10 s under a sibling build; scores differed by 2.4e-7 relative (a few `f32` ULPs — the scores are `f32`, widened with `as f64`); the rank-3/5 slots flipped because RRF quantises to `1/(60+rank)`. Each now asserts its invariant: commits below one-per-document plus the elapsed 500 ms windows, scores within 1e-6 relative with keys exact, and persistence as VECTORS-row count + full `k` + stable top-1 + survival of a pre-restart result. None of them was loosened into a constant that cannot fail. |
| **OPS-010** | `cargo xtask test` reported `verdict BLOCKED … 1 failed` and printed the last 25 lines of output — in a workspace run, the compile lines of the NEXT binary. | A gate that refuses must name what refused; identifying DEF-009 cost three full gate runs. It now prints every `test result: FAILED` and each `---- <test> stdout ----` block. |

### Still open, and why

| id | what | next |
|---|---|---|
| **OPS-011** | `amem graph <verb> --data-dir <live>` refuses with `Database already open. Cannot acquire lock.` (exit 2) while the service runs: redb is single-writer and the CLI takes a write handle. It works on a copy — measured: `cp` the `.redb` and the same verbs answer. | Either a read-only open, or a `--base-url` mode that queries the REST routes that now exist. Until then the printed walk is: HTTP against the service, or CLI against a copy. |
| **OPS-012** | `cargo xtask gate` includes `canary`, which probes the DEPLOYED binary. The gate therefore cannot be green before a deploy — the 09:23Z run said so itself (`RED graph-topics HTTP 404 — the RUNNING binary predates spec-31; deploy it`). | Decide the order deliberately: either `gate` reports `canary` as `pending-deploy` (a distinct verdict from BLOCKED), or the canary gains a target binary path so it can certify a staged artefact. Today's order was: green the repo-side components, deploy, canary, then re-run the gate. |

## 2026-12-15 (late) — spec-33 and spec-34

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **NEED-009** | **Entity graph in memory** (spec-34, Opus Q7 #1): `EntityGraphSnapshot` built at boot, swapped whole by `reload_entity_graph()`, all six readers use it | **closed** 2026-12-15 | parity 3/3 (`crates/server/tests/entity_snapshot_parity.rs`) + gate #11 OK | `_tmp/gate11-20261215.log`; bench `entity_snapshot_bench` on a copy of the live store |
| **OPS-013** | **Deploy builds a release binary** (was debug: 284 MiB; graph-context 504.9 ms debug vs 39.8 ms release, same store/query) | **closed** 2026-12-15 | `scripts/deploy-amem.sh` builds `--release`; live curl loop before (debug) and after (release) | `scripts/deploy-amem.sh:59-70`; bench numbers in spec-34 |
| **NEED-006** | **Codebase indexing** (spec-33): extractor + index + delta write + `amem index` CLI | **in flight** — code lands, gate green; 5/5 tests; demo-repo measured | warm `reparsed:0` + ≤2× demo-repo; callers agreement | `crates/core/tests/code_index.rs`; **open from the Opus review: F4 (topology), F5 (repo-scoped key), F6 (deleted file rows), F7/F8 (items + corpus readers)** |
| **NEED-010** | **Bridge edges `mentions`** (memory/decision item → code symbol) — the graphify feature worth taking | **next** | a query for a changed file returns the decisions that mention it | `docs/ops/OPUS-REVIEW-graph-functional-2026-12-15.md` Q3 design note |

### 2026-12-15 (night) — F5/F6/F7/F8 closed, concept graph default off

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **DEF-013** | Code graph: `CODE_FILES` keyed by repo\0path, so two repos cannot collide (F5) | **closed** 2026-12-15 | `two_repos_share_one_store_without_touching_each_other` | `crates/core/tests/code_index.rs` |
| **DEF-014** | Deleted file left its `CODE_FILES` row (and earlier item) behind (F6) | **closed** 2026-12-15 | `deleting_a_file_removes_its_nodes_edges_and_its_facts_row` | idem |
| **DEF-015** | Code items written raw into `ITEMS` (no index, Global scope) (F7) | **closed** 2026-12-15 | `no_item_is_written_for_a_code_file`; nothing writes ITEMS for code | `crates/core/src/store/redb_store.rs:apply_code_graph_delta` |
| **DEF-016** | Code rows flowed into corpus readers (topics showed `code`, hook context could inject code symbols) (F8) | **closed** 2026-12-15 | `code_rows_do_not_leak_into_the_corpus_readers` (corpus view of the snapshot; navigation still sees code) | `crates/server/tests/entity_snapshot_parity.rs` |
| **OPS-014** | Concept graph default is `false` (was true) and the four stale docs corrected (R-CG, Opus Q2) | **closed** 2026-12-15 | `--concept-graph` default false in `core/config.rs` and `server/config.rs`; docs say OFF + G1/G2/G3 | `crates/core/src/config.rs`, `crates/server/src/config.rs` |
| **NEED-006 (open rest)** | **F4** client-side extraction + server ingestion (`GET/POST /v1/code/:repo/*`), **F9** scoped call resolution, **F10** module map per crate root, **F11** non-lowercased code identity, **F15** named count reconciliation | **next** | a live `amem index` on a repo the service cannot read; callers recall ≥ 0.9 vs demo-repo | Opus review Q3/Q4 |
| **NEED-010** | Bridge edges `mentions` (memory item/decision → code symbol) | **next** | a changed file returns the decisions that mention it | Opus review Q3 design note |
| **NEED-003 / DEF-004 / DEF-005** | Writer freshness: incremental extraction in the idle window (coverage 2.8 %), ledger denominator decision, incremental≡rebuild parity | **open** | coverage rises overnight; parity test | Opus review Q5 ranks 2 and 7 |
| **OPS-011 / OPS-012** | `amem graph --base-url`; honest canary (`pending-deploy`, `build_id == HEAD && !dirty`, graph-lane/node/path probes) | **open** | falsify proves each new probe can red | Opus review Q7 #2 |

### 2026-12-15 (later) — F4/F9/F10 closed: the code index crosses the client/server seam

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **DEF-017** | **F4**: the service on host has no `/projects` and the CLI cannot open the live store, so `amem index` could not run anywhere | **closed** 2026-12-15 | `GET /v1/code/:repo/files` + `POST /v1/code/:repo/facts`; `amem index <path> --base-url …` parses client-side and sends only changed facts; server merges facts, rebuilds the graph delta and reloads the snapshot | `crates/server/src/routes/code.rs`, `crates/server/src/code_cli.rs`; `the_remote_round_trip_matches_the_local_index_and_sends_only_changed_files` (core) and `code_index_routes_accept_facts_and_report_files` (server) |
| **DEF-018** | **F9/F10**: calls resolved by globally unique final name; module map global (every `lib.rs` was module `""`) | **closed** 2026-12-15 | calls in tiers (same file → imported file → same crate → unique); modules keyed `(crate_root, module)` + cross-crate `use <crate_dir>::` | demo-repo 316 files: calls 3 977 → **6 783**, imports 373 → **664**, unresolved 17 629 → **13 672**; edges 9 364 → 12 461 |
| **NEED-006 (open rest)** | **F11** case-preserving code identity (`normalise` lowercases, so `mod Foo`/`struct Foo` collapse), **F15** named reconciliation vs demo-repo, **node names with `/` need percent-encoding** in `/v1/graph/node/:name` | **open** | — | Opus review Q3; measured: `demo%3Asrc%2Flib.rs%3A%3Aa` is 200, unencoded is 404 |
| **OPS-015** | `amem index --base-url` exercised against the LIVE service (end-to-end) | **next** | `amem index /projects/demo-repo --base-url http://192.0.2.10:7420` returns a report and `/v1/graph/node` reaches a code node | after this deploy |

### 2026-12-15 (performance) — engine question answered with measurements

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **OPS-016** | Performance analysis answering the engine-replacement proposal (CozoDB / SurrealDB / Grafeo / usearch / CSR / fjall) | **closed** 2026-12-15 | measured profile + per-option verdict | `docs/ops/AMEM-PERFORMANCE-ANALYSIS-2026-12-15.md` |
| **NEED-011** | **Inverted term index + adjacency map in the entity-graph snapshot**: `term -> [entity_idx]` and `name -> [edge_idx]`, built once at boot, so `context_for_query` (30 ms) and `graph_lane_run` (56 ms) stop scanning 8 627 entities / 14 335 relations per request | **next** | graph-context ≤ 15 ms and graph-lane ≤ 25 ms on the live service (today 72 / 90 ms) | analysis §3 rows 1–2 |
| **NEED-004** | Persist the HNSW index (boot rebuild is 5.15 s in release, 39 964 vectors) | **open** | boot-to-ready ≤ 1 s | journal 22:03:12–18Z |
| **OPS-017** | Measure the write path (hook ledger row, `/v1/memory/…/insights`) before any storage-engine discussion | **open** | p50/p95 of the two writes | analysis §2.4 |

### 2026-12-15 (performance, part 2) — NEED-011 closed

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **NEED-011** | Precomputed token sets per corpus entity in the snapshot; `context_for_query_indexed` + `graph_lane_run_indexed`; `ScopedGraph.entity_order` aligns tokens to the scoped order | **closed** 2026-12-15 | graph-context CPU 29.0 → **1.7 ms**; graph-lane CPU 49.8 → **21.5 ms**; parity test compares indexed vs dump render | `entity_snapshot_bench` on a copy of the live store; `crates/server/tests/entity_snapshot_parity.rs` |
| **NEED-012** | Adjacency map in the snapshot (`name -> edge indices`) so `graph_lane_after_ctx` stops rebuilding its adjacency BTreeMaps from 14 335 relations per request (the remaining 21.5 ms) | **next** | graph-lane CPU ≤ 5 ms | analysis §3 row 2 |

### 2026-12-15 (gate #14 red) — the HNSW rebuild is not deterministic under load

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **DEF-019** | The parallel HNSW rebuild (32 threads, batches) is not deterministic: under load the approximate graph differs run to run, so near-equal heads swap across a restart (`async/item-2` ↔ `async/item-6` at rank 1) | **open** | a rebuild twice on the same vectors yields the same top-k | `_tmp/gate14-20261215.log` (test_search_survives_restart, all-features pass); isolation runs 5/5 pass — only under load |
| **NEED-013** | Deterministic HNSW rebuild (fixed insertion order / deterministic batching or a load-independent seed), so a restart reproduces the same ranking | **open** | two rebuilds equal | DEF-019 |
| **DEF-020** (was a test defect) | `test_search_survives_restart` asserted key identity at the head twice on premises the system does not support; gate #18 measured the parallel rebuild promoting `graph/item-19` (outside the pre-restart top-5) to rank 1 with the score inside the band. Now it asserts: k preserved, top fused score within 5 % (BM25-only degradation fails here), ≥4 of 5 keys shared. No head-identity assertion (DEF-019 / NEED-013) | **closed** 2026-12-15 | test green 3× plus gate #19 | `crates/core/tests/integration_persistence.rs` |

### 2026-12-15 (performance, part 3) — the default scope stops cloning

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **NEED-011 (part 2)** | `ScopeMode::All` cloned 8 627 entities + 14 335 relations per request only to reorder them for a ranking that ignores the order; `entity_graph_scope_counts` built the whole scoped graph for two counts | **closed** 2026-12-15 | live graph-context **7.0 ms** (was 53.6 with 011 part 1, 72 before, 892 in debug); graph-lane **34.4 ms** | deploy7 `_tmp/deploy7-20261215.log`, `0.1.0+ad28a6a` |
| **NEED-012** | Adjacency map in the snapshot so `graph_lane_after_ctx` stops rebuilding its `BTreeMap<String, BTreeMap<String, usize>>` from 14 335 relations per request (the remaining 21.5 ms of graph-lane CPU) | **next** | graph-lane ≤ 15 ms live | analysis §3 row 2 |
| **NEED-013 / DEF-019** | Deterministic HNSW rebuild (parallel rebuild is not deterministic under load; near-equal heads swap across restarts) | **open** | two rebuilds equal | gate #14 |
| **NEED-004** | Persist the HNSW index (boot rebuild 5.15 s for 39 964 vectors in release) | **open** | boot-to-ready ≤ 1 s | journal 22:03:12–18Z |
| **OPS-017** | Measure the write path (hook ledger row, `/v1/memory/…/insights`) before any storage-engine discussion | **open** | p50/p95 of the two writes | analysis §2.4 |

### 2026-12-15 (performance, part 4) — NEED-012 closed

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **NEED-012** | Adjacency map built once in the snapshot (`graph_retrieval::build_adjacency`, `EntityGraphSnapshot::corpus_adjacency`); `graph_lane_run_indexed_with` reuses it instead of rebuilding a nested BTreeMap from 14 335 relations per request | **closed** 2026-12-15 | bench release on a copy of the live store: graph_lane CPU 21.5 → **3.6 ms** (candidates 305, same set); snapshot boot build 68.8 → 101.5 ms once | `entity_snapshot_bench`; integration_graph_lane 35/35, graph_lane_surface 12/12, snapshot parity 4/4 |

### 2026-12-15 (operability) — OPS-011 closed

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **OPS-011** | `amem graph node|neighbours|path|topics --base-url http://host:7420` calls the HTTP routes instead of opening the store (the CLI could never open the live store while the service held it: `Database already open`); entity names are percent-encoded so `repo:path::symbol` survives the route path | **closed** 2026-12-15 | `amem graph node redb --base-url …` answers against the live service | `crates/server/src/graph_cli.rs`, `crates/server/src/config.rs` |

### 2026-12-15 (late night) — phantom contains edges, honest canary

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **DEF-021** | Code graph: the extractor qualifies symbols with the module prefix (`calc::add`), so the `contains`/`case_of` lookups built `repo:path::calc` — a node that never exists. Every module file's `contains` edges pointed FROM a phantom, and `case_of` targets were bare idents | **closed** 2026-12-15 | `a_module_file_owns_its_symbols_and_no_phantom_container_exists` (file→symbols, no phantom, case_of target is an entity incl. module-qualified enum) | `crates/core/tests/code_index.rs`; `crates/core/src/code_index.rs:build_graph` |
| **OPS-012** | Canary honesty: describes the RUNNING binary (`git_dirty` → RED; `git_hash` behind HEAD → `pending-deploy`, not red), and probes `graph-lane` + one `graph/node` name from the context answer | **closed** 2026-12-15 | `cargo xtask canary` prints health/context/lane/node/topics with the new verdicts | verified against the live service 2026-12-15T23:3xZ |

### 2026-12-15 (end of night) — live end-to-end verified; what remains

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **OPS-015** | `amem index /projects/demo-repo --base-url http://192.0.2.10:7420` against the LIVE service | **closed** 2026-12-15 | first run 316 files / 3 918 defs / 12 461 edges written in 279 ms server-side; second run `reparsed: 0, skipped_write: true` (84 ms); topics stay 170 (no `code` topic); graph-context 3.2 ms, graph-lane 14.5 ms | `_tmp/deploy9-20261215.log`, live curl loop |
| **F11** | Code identity is lowered by `normalise` (`mod foo` / `struct Foo` collide; `impl T` with `struct T`) — violating D1 (identity = qualified path). Needs a code-only key that preserves case through store key, snapshot lookup and relation endpoints | **open — next** | `mod foo` and `struct Foo` in one file are two entities with the right edges | Opus review F11 |
| **F15** | Named count reconciliation vs `demo-repo graph build` (defs 3 918 vs 4 052, edges differ by model) — acceptance is defs parity on the common subset with each delta named, and callers agreement on 50 sampled symbols (recall ≥ 0.9) | **open — next** | a measured table with named deltas + callers recall | Opus review F15/Q4 |
| **NEED-010** | Bridge edges `mentions` (corpus entity/decision → code symbol) so "what does this change touch" returns the design knowledge too | **open** | a changed file's node returns the decisions that mention it | Opus review Q3 design note; QUEUE row 2026-12-15 (late) |
| **NEED-003 / DEF-004 / DEF-005** | Writer freshness: incremental entity extraction in the idle window (coverage 1 184 / 42 950 = 2.8 %), ledger denominator decision (needs the operator), incremental≡rebuild parity | **open — weeks** | coverage rises overnight without 5xx; parity test | Opus review Q5 rank 2 |
| **NEED-004** | Persist the HNSW index (boot rebuild 5.15 s for 39 964 vectors in release) | **open** | boot-to-ready ≤ 1 s | journal 22:03:12–18Z |
| **DEF-019 / NEED-013** | Deterministic HNSW rebuild (gates #14/#18/#19: near-equal heads swap, up to 2 of 5 results replaced under load) | **open** | two rebuilds on the same vectors give the same top-k | `integration_persistence` comments 2026-12-15 |
| **OPS-017** | Measure the write path (hook ledger row, `/v1/memory/…/insights`) before any storage-engine discussion | **open** | p50/p95 of the two writes | analysis §2.4 |

### 2026-12-15 (night, F11 + F15)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **F11** | Code identity is case-sensitive: `graph_key(name)` = exact name for code nodes (`repo:path`, `repo:path::symbol`), `normalise` for corpus names; used in the store keys, snapshot `by_name`, edge endpoints, nav/reader/retrieval lookups | **closed** 2026-12-15 | `two_symbols_differing_only_by_case_are_two_entities` (`struct Widget` + `fn widget` are two nodes) and `graph_key_keeps_code_case_and_lowers_corpus_names` | `crates/core/src/entity_graph.rs`, `crates/core/tests/code_index.rs`; callers recall rose 0.770 → 0.918 |
| **F15** | Named reconciliation vs `demo-repo graph`: per-kind defs deltas (fn +47, method −11, struct/enum/impl +1 each, const +3, static +2, type +15; common sum +59), callers recall 0.918 on 27 sampled symbols (≥0.90 bar met), 5 misses named by class | **closed** 2026-12-15 | the table in the doc, measured on the same 316 files | `docs/ops/F15-CODE-GRAPH-RECONCILIATION-2026-12-15.md`; `IndexReport.symbol_kinds` |
| **F9-next** | The 5 missed callers are method-call / test-module cases: a receiver-scope tier (type of `self`/receiver) would close them | **open** | recall ≥ 0.98 on the same sample | doc §3 |

### 2026-12-16 (NEED-010)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **NEED-010** | Bridge edges `mentions`: a corpus entity that names a code symbol (its normalised name equals the symbol's last path segment, ≥3 chars) gets a `mentions` relation to it carrying up to 3 of the entity's item keys; rebuilt after every code-index apply (`code_index::mentions_for` + `RedbStore::replace_mentions`); corpus readers unchanged (`related` only) | **closed** 2026-12-16 | `mentions_bridge_links_a_corpus_entity_to_the_code_symbol_it_names` (server) + `mentions_for_links_a_corpus_entity_to_the_symbol_whose_tail_it_names` (core): the edge exists in navigation and no `code` topic appears | `crates/core/src/code_index.rs`, `crates/core/src/store/redb_store.rs`, `crates/server/tests/entity_snapshot_parity.rs` |

### 2026-12-16 (F9-next + DEF-022)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **F9-next** | Call resolution by call shape: method calls resolve only against methods (`same file → crate → unique`), free calls against free functions (`same file → imported file → crate → unique`); the extractor now visits match-arm guards | **closed** 2026-12-16 | callers recall 0.918 → **0.934** (57/61), extras 0; `retire` no longer points at `rust::scopes::join` and reaches `is_cross_device` | `a_method_call_does_not_resolve_to_a_free_function_and_resolves_same_file`, `a_call_in_a_match_guard_is_recorded`, F15 doc §3 |
| **DEF-022** | Facts cache was keyed by sha256 only: a PARSER fix never reached a file that does not change again. `CodeFileState.extractor` + `EXTRACTOR_VERSION = 2`; a mismatched state is reparsed (server reports its version on `GET /v1/code/:repo/files`) | **closed** 2026-12-16 | `stored_states_carry_the_extractor_version`; route test asserts `extractor_version` in the response | `crates/core/src/code_index.rs`, `crates/server/src/routes/code.rs` |

### 2026-12-16 (DEF-023 + repair path)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **DEF-023** | `CodeFileState` was stored as positional bincode; adding `extractor` made every older state undecodable, the reader's `if let Ok` dropped them SILENTLY, and the rows they owned became orphans (measured live: 316 files reparsed, 16 405 rows inserted, 0 deleted, the stale `gc::retire -> rust::scopes::join` edge survived). Fixed: states are JSON (forward-compatible), the reader accepts JSON / bincode current / bincode V1 (extractor 0) and returns an ERROR on anything else | **closed** 2026-12-16 | `a_state_written_before_the_extractor_field_still_reads_back` | `crates/core/src/code_index.rs`, `crates/core/src/store/redb_store.rs` |
| **OPS-018** | Repair path for orphaned code rows: `DELETE /v1/code/:repo` (route, behind auth) + `amem index <path> --purge` (local and remote) removes every `CODE_*` entity, its relations and its `CODE_FILES` states | **closed** 2026-12-16 | `purge_removes_one_repo_and_leaves_the_other_alone`; route test: node 200 → DELETE → 404 | `crates/core/src/store/redb_store.rs:purge_code_repo`, `crates/server/src/routes/code.rs` |

### 2026-12-16 (OPS-017)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **OPS-017** | Write path measured on a copy of the live store with the deployed release binary (0.1.0+ba9b510, 42 727 items), the hook's exact POST /v1/memory/workspace/insights body: ledger row (new key) **p50 43.9 / p95 55.2 ms**; upsert (same key) **p50 9.5 / p95 10.9 ms**; search reference 0.3 ms; in-process embedder (no network hop). Boot to semantic-ready **7.8 s** (listening at 2.9 s, HNSW rebuild 4.8 s) — NEED-004 data point | **closed** 2026-12-16 | the table in the doc | `docs/ops/OPS-017-WRITE-PATH-2026-12-16.md` |

### 2026-12-16 (NEED-004 — HNSW graph persisted)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **NEED-004** | The HNSW graph is dumped to `<data_dir>/hnsw-cache/` (`index.hnsw.graph` 21 MB, `index.hnsw.data` 62 MB, `index.keys` 2.4 MB = 82 MB) after every rebuild and restored on the next boot, reconciled with the items written since the dump (items in the dump keep their id; keys gone become tombstones; new items inserted one by one, up to 1024; a dump that covers less than half the corpus is declined). Cache header pins dim + construction parameters; a dump from another corpus/dimension is ignored, never trusted. Measured on the copy of the live store (42 727 items, 39 793 vectors): rebuild 27.917→33.000 = **5.08 s** vs restore+dump 56.529→57.422 = **0.89 s** (5.7× faster, −4.2 s per boot) | **closed** 2026-12-16 | `the_dumped_graph_is_restored_and_reconciled_with_what_changed`, `a_cache_that_does_not_match_the_items_is_ignored_not_trusted` | `crates/core/src/vector/hnsw_backend.rs`, `crates/core/tests/hnsw_cache.rs`, boot1.log/boot2.log in `_tmp/amem-ops017` |

### 2026-12-16 (DEF-024 — corpus load wiped the code graph)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **DEF-024** | `replace_entity_graph` did `et.retain(_, false)` / `rt.retain(_, false)` on ENTITY and RELATION: every `amem entity-graph load` deleted the whole code graph (CODE_* entities, calls/contains/imports/case_of) and the `mentions` bridge, and it never cleared the ENTITY_BY_ITEM / RELATION_BY_ENTITY rows of what it removed (stale mappings accumulated). Now: only corpus rows are removed (rows of the removed entities are unlinked from both multimaps), code kinds are kept, and the `mentions` bridge is rebuilt in the same transaction against the CODE_SYMBOL entities that remain | **closed** 2026-12-16 | `a_corpus_graph_load_keeps_the_code_graph_and_rebuilds_the_mentions_bridge` (code entities + relations survive, bridge rebuilt, empty reload removes only the corpus side) | `crates/core/src/store/redb_store.rs:replace_entity_graph_once` |



Report: `docs/ops/OPUS-REVIEW-rereview-2026-12-16.md` (session `b6495153-…`, resumed; 19 KB).

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **F9-next (3b)** | Path calls resolve again: a free/path call (`S::new()`, `Self::helper()`) may reach an associated fn, a method call still only a method; the vacuous negative test replaced by `a_method_call_does_not_resolve_to_a_free_function_and_path_calls_do` (method call in its own fn; `S::new()` asserted) | **closed** 2026-12-16 | the new test | `code_index.rs` candidate filter; re-review §1 3b |
| **N4-1..N4-4** | NEED-004 corrections: restore only on the boot rebuild (`restore_once`); per-key 64-bit vector hash in `index.keys` (changed vector → re-insert); no re-dump after a restore (the dump stays the full-rebuild one); keys-vs-graph point-count check; keys published via tmp+rename with logged errors; dump basename asserted; codebook published after the inner swap | **closed** 2026-12-16 | 5 tests in `crates/core/tests/hnsw_cache.rs` (restore+reconcile, changed vector, runtime rebuild is full, keys mismatch refused, stale corpus) | re-review §2 |
| **Mentions (item 6)** | `RedbStore::rebuild_mentions` + call from the local `amem index --data-dir` path; corpus loads rebuild it in-transaction (DEF-024) | **closed** 2026-12-16 | `the_local_index_path_rebuilds_the_mentions_bridge` | |
| **OPS-019** | Perf from the operator's recipe: `rayon` parallel parse of the changed files (cold demo-repo `parse_ms` 354 → 66); skip post-apply reload/mentions on `skipped_write` (no-op POST 455–506 → 166–191 ms local). Doc: `CODE-GRAPH-PERFORMANCE-OPTIONS-2026-12-16.md` (ranked: symbol text search J, fast walk D+C, blake3 E, stack-graphs F) | **closed** 2026-12-16 | measurements in the doc | |
| **OPS-020** | `amem graph check`: count relations whose source/target is not an ENTITY key (per kind); must report 0 on live | **open — next** | a status/CLI counter + a test that plants a dangling edge | re-review §3 rank 7 |
| **DEF-025** | An older client (extractor < stored max) can downgrade facts by posting old-version payloads; refuse facts with `extractor` older than the stored state | **open** | POST `extractor=1` to a copy → 409 | re-review §1 10 |
| **DEF-019/NEED-013 (measure first)** | Measure overlap@10 between two full rebuilds and vs brute force on the 40k copy; if ≥0.95 document and restore the set assertion in `integration_persistence` | **open** | the number | re-review §3 rank 5 |
| **NEED-003 / DEF-004 / DEF-005** | Writer freshness ~2.7 %; DEF-004 (denominator) is the operator's decision | **open** | nightly coverage = Σ topics.items ÷ live_items; hook p95 must not move | re-review §3 rank 4 |
| **Records hygiene** | Commit the F15 recall script + JSON, OPS-017 probe + raw timings | **open** | re-run reproduces the quoted figures | re-review §3 rank 9 |

### 2026-12-16 (OPS-020, DEF-026, live numbers after 006269b)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **OPS-020** | `amem entity-graph check --data-dir <abs>`: counts relations whose source/target is not an ENTITY key, per kind, exit 1 when anything dangles (`RedbStore::dangling_relations`) | **closed** 2026-12-16 | `the_integrity_check_finds_a_relation_whose_endpoint_is_not_an_entity`; run on a local demo-repo store: found **3 dangling `case_of`** edges | `crates/core/src/store/redb_store.rs`, `crates/server/src/entity_graph_cli.rs` |
| **DEF-026** | The dangling edges were `case_of` from variants of an enum declared INSIDE a function body (`graph.rs::enum Mark`): fn-local items get no entity, the variants produced a case site and the edge pointed at a missing node. `build_graph` now writes a `case_of` edge only when the enum entity exists | **closed** 2026-12-16 | `a_case_of_edge_is_only_written_when_its_enum_entity_exists`; after re-index the check must report `dangling 0` | `crates/core/src/code_index.rs` |
| **OPS-019 (live)** | After deploy `0.1.0+006269b`: no-op `POST /v1/code/demo-repo/facts` **116–151 ms** (was 455–506); warm remote `amem index --base-url` **162–173 ms** wall (was 612); boot after the same deploy did a full rebuild (v2 dump header rejected) then dumped v3 in 166 ms (40 607 vectors) | verified 2026-12-16 03:03Z | the three numbers above | journal `03:03:23–29` |

### 2026-12-16 (OPS-021 code-index as a feature)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **OPS-021** | Code indexing is its own cargo feature: `agent-memory-core/code-index = ["entity-graph"]` (gates `pub mod code_index` and the `code_*` store/memory methods) and `agent-memory-server/code-index = ["entity-graph", "agent-memory-core/code-index"]` (gates `code_cli`, `Command::Index`, the `/v1/code/:repo/*` routes), **in `default`** so a plain build carries it; `cargo xtask features` now also requires `code-index` in `default` and `/v1/code/` in the binary. `graph_cli` gated on `entity-graph` so `--no-default-features` compiles | **closed** 2026-12-16 | server check compiles in the three combinations (none / entity-graph / default); `xtask features` OK; gate | `crates/*/Cargo.toml`, `crates/*/src/lib.rs`, `crates/server/src/routes/mod.rs`, `xtask/src/features.rs` |

### 2026-12-16 (NEED-014 — concept graph functional, operator reminder)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **NEED-014** | Operator: «nao esquecer que o grafo de conceitos tem de estar funcional!». Measured on the 42 727-item copy with `AGENT_MEMORY_CONCEPT_GRAPH=true`: the boot rebuild from live items takes **103 s** (03:22:02 → 03:23:45), builds **582 844 nodes / 6 263 411 edges**, RSS +~370 MB, and blocks `amem listening`. Its only reader `retrieve_related` has **no route**; default is `false` in both crates and the unit drop-in says `AGENT_MEMORY_CONCEPT_GRAPH=false` | **open — next** | (1) the rebuild is non-blocking at boot (listening before the graph is ready, swap when done); (2) `index_item`'s `find_edge` linear scan is replaced by an edge map (the 103 s is dominated by petgraph `find_edge` over 6.3M pairs); (3) a reader exists (`GET /v1/memory/:topic/related?q=…` or an expansion step in search when enabled); (4) `--concept-graph` default `true` and the unit drop-in removed; (5) live boot shows the ready log line without moving the health latency | this row + `concrete-boot.log` in `_tmp/amem-ops017` |

### 2026-12-16 (NEED-014 first step — concept graph functional)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **NEED-014 (part 1)** | Concept graph enabled again and given a reader: (1) `concept_graph_enabled` default `true` in `core::MemoryConfig` and `--concept-graph` default `true` in the server (the unit's `concept-graph.conf` drop-in says false and is to be retired); (2) the boot rebuild is DEFERRED: `new_with` records it in `PendingIndexRebuild.concept_graph` and `rebuild_index` builds it from the live items AFTER the listener is up (it blocked listening for 103 s on 42 727 items); (3) `GET /v1/memory/:topic/related?q=&k=` is the route to its only reader `retrieve_related` | **closed (first step)** 2026-12-16 | `test_related_route_answers_with_graph_expanded_results`; live boot log shows `concept graph rebuilt from live items (background)` after `amem listening` | `crates/core/src/memory.rs`, `crates/server/src/routes/related.rs`, `config.rs` |
| **NEED-014 (part 2)** | The rebuild itself: 103 s / 582 844 nodes / 6 263 411 edges / +370 MB RSS on 42 727 items — dominated by petgraph `find_edge` inside `index_item` (a linear scan per pair); an edge map (or batched pair counting in `rebuild_from_items`) is the next step; plus the retrieval quality gates (G1/G2/G3) still stand unfixed | **open** | rebuild ≤ 10 s and RSS bounded; a gate run of the lexical lane | measured 2026-12-16 03:22–03:23Z on `_tmp/amem-ops017` |

### 2026-12-16 (NEED-014 part 2a — rebuild 106 s → 14 s, identical graph)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **NEED-014 (part 2a)** | `ConceptGraph::rebuild_from_items` no longer goes through `index_item`'s petgraph `find_edge` (linear scan per pair): it does the same df / live_items / retired-hub bookkeeping over hash maps keyed by packed (u32, u32) ids and builds the DiGraph once at the end. Measured on the 42 727-item copy: `elapsed_s=14` (was 106), **identical graph** `nodes=582844 edges=6263411`; live boot: listening then background rebuild, health 0.6 ms throughout | **closed** 2026-12-16 | parity: node/edge counts equal to the pre-change build; `integration_graph_derived` 5/5; graph unit tests 36/36 | `crates/core/src/graph.rs` |
| **NEED-014 (part 2b)** | Still open: RSS with the graph loaded is ~1.1 GB on the live store (6.3 M edges); the lexical lane's retrieval-quality gates (G1/G2/G3, 2026-09-25) remain unaddressed | **open** | memory bounded; a gate run of the lexical lane | — |

### 2026-12-16 (DEF-025 — refuse facts from another extractor version)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **DEF-025** | `FileFactsUpdate.extractor_version` (serde default 0 = a client that predates the field); `apply_file_facts` refuses any update whose version differs from `EXTRACTOR_VERSION` with `InvalidConfig` (HTTP 400) before touching the store, so an older client can no longer downgrade a file's facts (they used to be stored labelled with the SERVER's version, hiding the mismatch forever) and a newer client's facts are not mislabelled either. `collect_updates` sends the version | **closed** 2026-12-16 | `an_update_from_another_extractor_version_is_refused_and_writes_nothing` (older, missing/0, newer refused and store empty; same version accepted as control); `code_index` 19/19 | `crates/core/src/code_index.rs` |

### 2026-12-16 (DEF-019 / NEED-013 — measured: overlap@10 0.965, recall@10 0.89)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **DEF-019 / NEED-013 (measurement)** | New `examples/hnsw_overlap_probe.rs` (copy store, 2 independent full rebuilds of the same vectors + exact brute-force cosine top-k). On the 39 793-vector, dim-384 copy (`_tmp/amem-ops017`, 20 self-queries, k=10): build 4.5 s each; **overlap@10 between two rebuilds mean 0.965** (15/20 queries 1.00, 4 queries 0.90, min 0.90); **recall@10 vs brute force 0.895 / 0.890** | **measured** 2026-12-16 | raw rows in `_tmp/amem-ops017/overlap-probe.txt`; the set-equality assertion of `integration_persistence` is NOT restored: the per-query worst case (0.90) and gate #18/#19's 3/5 under load show a from-scratch approximate rebuild does not hold the set — NEED-013 (deterministic rebuild) stays open; mean ≥ 0.95 documents the practical bound | `crates/core/examples/hnsw_overlap_probe.rs` |

### 2026-12-16 (Records hygiene — F15 recall script + JSON, OPS-017 probe + raw timings)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **Records hygiene** | `scripts/archive/f15-callers-recall.py` (sample or `--replay`) reproduces F15 §3 exactly: 27 symbols / 61 demo-repo callers / 57 matched / **0.934**; the three sample JSONs are committed under `docs/ops/F15-callers-*.json`. `scripts/archive/ops017-write-probe.py` + `docs/ops/OPS-017-raw-timings-2026-12-16.txt` reproduce the write-path probe (fresh-key run id; re-run on the same copy gave ledger p50 11.3 / p95 19.3 ms, upsert 9.4 / 11.6 ms — recorded in the doc as observed, first figure 43.9/55.2 kept as the conservative one) | **closed** 2026-12-16 | re-run prints 0.934; probe writes 60 raw rows + summary | `scripts/*.py`, `docs/ops/F15-*`, `docs/ops/OPS-017-*` |

### 2026-12-16 (F9-next closed — callers recall 1.000; macros + Expr::Assign)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **F9-next** | The 4 remaining caller misses were extractor blind spots, fixed in `crates/codeidx/src/lib.rs`: macro arguments are parsed as an expression list (`Punctuated<Expr, Comma>::parse_terminated`) instead of scanning `name(` in the token Display string (which spaces every token, so no call with arguments inside a macro was ever seen); the visitor gained the `Expr::Assign`, `Cast`, `Field`, `Index`, `Repeat`, `Break` arms (RHS of an assignment was skipped whole); `EXTRACTOR_VERSION` 2 → 3 so stored facts are reparsed | **closed** 2026-12-16 | F15 replay: 61/61 = **1.000**, extras 0; tests `a_call_inside_a_macro_argument_is_recorded`, `a_call_in_an_assignment_rhs_closure_is_recorded`; demo-repo `calls` edges 5 983 → 7 192 | `F15-callers-f9next2-2026-12-16.json` |

### 2026-12-16 (operator decisions Q1–Q6 — see docs/ops/OPERATOR-DECISIONS-2026-12-16.md)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **DEF-004 (decision)** | Ledger rows (`workspace/activity/…`) are TELEMETRY: excluded from the coverage metric and from extraction; coverage counts knowledge only. Option 2 (treat as knowledge) recorded for a future A/B test | **decision made** 2026-12-16 | `GET /v1/graph/stats` returns knowledge_items / telemetry_items / knowledge_coverage | `OPERATOR-DECISIONS-2026-12-16.md`, `entity_graph_nav.rs` |
| **DEF-019 / NEED-013 (decision)** | Recorded known limitation: rebuilds share 0.965 top-10 (min 0.90), recall 0.89; cache restores make a from-scratch rebuild rare; no deterministic rebuild investment | **closed as known limitation** 2026-12-16 | the measurement + the decision doc | `OPERATOR-DECISIONS-2026-12-16.md`, `examples/hnsw_overlap_probe.rs` |
| **Consolidate audit** | `POST /v1/memory/consolidate` logs caller user-agent + opts on entry and archived/merged/llm_calls on exit. Backup diff: 05:30Z generation has 43 534 live items → the drop to 42 211 happened after 05:30Z | **closed** 2026-12-16 | journal line `consolidate: … (audit)` on the next call | `crates/server/src/routes/consolidate.rs` |
| **Disk warn at 85 %** | `disk-guard.sh` (skill disk-janitor, symlinked at `/projects/scripts/disk-guard.sh`) `DISK_WARN_PCT` default 90 → 85 (act at 95 unchanged) | **closed** 2026-12-16 | dry-run reports warn at 85 % | `~/.hermes/skills/devops/disk-janitor/scripts/disk-guard.sh` |

### 2026-12-16 (Q3 result, DEF-005 parity, Q2 partial)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **Q3 (NEED-014 2b) — gold set + gate** | Gold set `docs/ops/GRAPH-LANE-GOLD-2026-12-16.jsonl` (24 real questions) + `examples/concept_graph_eval.rs` comparing `retrieve_related` (concept-graph expanded) with `retrieve_semantic` (plain hybrid) on the 05:30Z copy: base hits 15/24, related 7/24, gained 0, lost 8, overlap 0.358, gained/lost 0.00 vs bar >= 2 | **gate FAILED → not wired into search** (per operator decision Q3 option 1) | raw `docs/ops/CONCEPT-GRAPH-EVAL-2026-12-16.txt` | `crates/core/examples/concept_graph_eval.rs` |
| **DEF-005 (parity)** | `GraphBuilder::from_graph` seeds a builder from an existing graph so new items fold in incrementally (the merge the runner needs); `an_incremental_merge_over_a_seeded_builder_matches_a_full_rebuild` proves incremental == full rebuild | **parity half closed** 2026-12-16 | test passes; `entity_graph` lib tests 29/29 | `crates/core/src/entity_graph.rs` |
| **NEED-003 (runner)** | Minimal maintenance runner (lease + idle gate + extraction loop from `examples/entity_extract_corpus.rs` moved into the lib + pending KNOWLEDGE items only). LLM extraction over the pending knowledge items has a cost (ollama-cloud) — needs the extraction loop in the binary | **open — the only remaining item of the list** | a drained run over a copy with lease/idle-gate tests | — |

### 2026-12-16 (NEED-003 minimal runner closed)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **NEED-003 (minimal)** | `amem entity-graph drain --data-dir <dir> [--cache] [--limit] [--idle-secs] [--concurrency]`: lease (`maintenance.lock`, exclusive; stale > 1 h taken over; released on drop) → idle gate (redb mtime age >= idle_secs) → pending KNOWLEDGE items only (telemetry skipped, DEF-004) → extraction via `llm-config.json`/`AGENT_MEMORY_LLM_API_KEY` (resumable cache) → incremental merge (`GraphBuilder::from_graph`) → `replace_entity_graph` (corpus side). Module `crates/core/src/maintenance.rs`; CLI arm in `entity_graph_cli.rs` runs on its own thread/runtime | **closed** 2026-12-16 | unit tests 3/3 (lease exclusive + stale takeover + pending filter); on a copy: idle gate refused (88 s ago), no-key refused; real run limit 2 concurrency 1: pending 2, ok 1, errors 1, `wrote_graph true`, entities 13 347→13 355 (20.7 s) | `crates/core/src/maintenance.rs` |

### 2026-12-16 (Opus full-codebase review, F01 auth rollout — DEF-027, NEED-015)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **OPS-022** | Opus whole-codebase review at HEAD `22a1caf` (session `8001466e`, plan mode, 66 turns, $9.65): 25 ranked findings F01-F25, optimizations O1-O10, measurement plan M1-M10, ordered proposals 0-9. Report: `docs/ops/OPUS-REVIEW-codebase-2026-12-16.md`. M1/M2 measured: BEARER count = 0 (F01 blocker confirmed); 05:00 consolidation failed (HTTP 000000, status=2) and archived=0, C77=0 -> the ~1 323-item drop is NOT explained by consolidation. | closed (review + M1/M2) | report on disk; findings listed | report; queue this row |
| **DEF-027 (F01/F16)** | Auth by construction: ONE `bearer_auth` layer over REST and `/mcp` (MCP tools built with no per-tool token; the seven copies retired from the server path); constant-time token compare; MCP allowed-hosts guard re-enabled (loopback default + `AGENT_MEMORY_ALLOWED_HOSTS`); start-up REFUSES non-loopback bind without a token unless `--insecure-no-auth`; `ConsolidateMemoryInput::validate()` (decay_floor in [0,1), archive_grace_days >= 1, half_life_days > 0, llm_config.base_url http(s)) called by REST (400) and MCP; `LlmConfig` Debug redacts `api_key`; consolidate audit logs switches, not the whole opts struct. Callers send the token when present: hooks (`~/.hermes/amem-bearer`), mcp.py script, canary, `deploy/canary.sh`, `deploy/cron/amem-{consolidate-cron,backup}.sh`, amem CLI (`AGENT_MEMORY_TOKEN`). Unit carries `EnvironmentFile=-%h/.config/amem/bearer.env` and `AGENT_MEMORY_ALLOWED_HOSTS`. | closed in code (deploy next) | `crates/server/tests/auth_matrix.rs`: every route family + `/mcp` = 401 without/with wrong token; right token passes REST and MCP; health open; `cargo xtask gate` | `auth.rs`, `routes/mod.rs`, `mcp/src/lib.rs`, `routes/consolidate.rs`, `config.rs`, `main.rs`, `xtask/src/canary.rs` |
| **NEED-015** | Mirror the REST endpoints that have no MCP tool: `GET /v1/memory/:topic/items/*key` (read), `DELETE /v1/memory/:topic/items/*key` (archive/delete), `GET /v1/memory/:topic/related` (concept graph), `GET /v1/memory/:topic/graph-context`, graph navigation (`/v1/graph/{node,path,topics,stats}`), code-index (`/v1/code/:repo/files`, `POST .../facts`, `DELETE /v1/code/:repo`). Today only 8 of 17 REST routes have a tool; MCP `graph_lane` also ignores `entity_graph_enabled` (F23). | open (operator: «isso, mais um task») | each route has a tool in `crates/mcp/src/tools.rs` with a parity test; gate | `crates/mcp/src/tools.rs`; `routes/mod.rs` |

### 2026-12-16 (F02 one-line fix + F04 input bounds — DEF-028, DEF-029)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **DEF-027 (deploy)** | Auth live on host: 48-byte token in `/root/.hermes/amem-bearer` (0600) and `~/.config/amem/bearer.env` (0600); unit carries `EnvironmentFile=-%h/.config/amem/bearer.env` and `AGENT_MEMORY_ALLOWED_HOSTS`; cron/backup scripts synced with dated `.old-<ts>` backups; deploy script sends the bearer token over stdin for its verify calls and refuses if a protected route answers anything but 401 with no token. Measured 14:00Z: `/v1/graph/topics` = 401 (no/wrong token), 200 with token; `/mcp` = 401 without; `/v1/health` open; `cargo xtask canary` health + graph-context HTTP 200. | closed (deploy done; clean rebuild pending commit) | probe matrix above | `scripts/deploy-amem.sh`; this row |
| **DEF-028 (F02)** | `entity_reader::neighbours` used `normalise(name)` which lower-cases; a code node key is case-preserving (`graph_key`), so every symbol with an uppercase letter (every `Type::method`, struct, enum, trait) returned `neighbours: []`. Now `graph_key(name)`; unit test `neighbours_match_code_nodes_with_uppercase_keys` (uppercase code key matches; corpus name still normalised). | closed in code | new test + `cargo xtask gate`; M7 replay with >= 10 uppercase symbols still to run | `crates/core/src/entity_reader.rs` |
| **DEF-029 (F04)** | Input bounds: `k` clamped to 1..=200 on search, related, graph-context, graph-lane (400 above), same bound in the MCP tools search_memory / retrieve_by_tag / graph_lane; `max_visited` <= DEFAULT_MAX_VISITED on /v1/graph/path; `hops` out of 1..=3 on graph-lane stays a 400 (the existing contract test `multihop_hops_out_of_range_is_400` pinned it; clamping broke it in gate #51 and was reverted). Test `crates/server/tests/input_bounds.rs` (k=1e8 and k=0 -> 400; normal k passes). Hooks use k=6-10. | closed in code | test + gate | `routes/{search,related,graph_context,graph_lane,graph_navigation}.rs`, `mcp/src/tools.rs` |
| **DEF-030 (open, flake)** | Gate #47: `integration_phase5_quantization::test_search_results_unchanged` failed once ("should get at least 9 results; got 4"); two standalone reruns passed (4/4). 20 items stored, then `retrieve_semantic(topic, q, 10)`. Suspected timing/race under parallel test load (not loosened, not skipped). | open | reproduce with `cargo test -p agent-memory-core --all-features --test integration_phase5_quantization` under load; find the dropped-items mechanism before touching the assertion | gate47 log; this row |

### 2026-12-16 (test flake #2 fixed by polling — DEF-031)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **DEF-031** | Gate #50: `http_smoke::test_related_route_answers_with_graph_expanded_results` failed once under the gate's parallel load (related answered `{"results":[]}`) because the test slept a fixed 700 ms waiting for the 500 ms BM25 commit window; passed 3/3 standalone. Fixed the WAIT, not the assertion: the test now polls `/search` until `rel-1` is visible (up to 6 s) and then asserts the related route returns it. | closed | test passes standalone and inside the gate | `crates/server/tests/http_smoke.rs` |

### 2026-12-16 (F03 — consolidation keeps what it consumes, DEF-032)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **DEF-032 (F03a/c)** | Multi-version archive: new redb table `ARCHIVE_VERSIONS` keyed `"{key}@{archived_at_nanos}"`. `archive_item` MOVES an existing `ARCHIVE[key]` body into it before the new archive takes the slot (C77 warn line + counter kept); `archive_version(&item)` preserves the canonical item's pre-merge body before `apply_merge` overwrites it; `archive_versions(key)` reads them; `hard_delete_item` removes the versions of the key too. Tests: `integration_persistence::test_archive_overwrite_is_counted_and_replaces_prior_body` now asserts body_1 is kept in ARCHIVE_VERSIONS and removed by hard delete; `archive_version_count`. | closed in code | tests + gate | `store/schema.rs`, `store/redb_store.rs`, `consolidate.rs` |
| **DEF-032 (F03b/d)** | `apply_merge` returns `(canonical, absorbed_archived)`: a failed archive of the absorbed key is logged (`tracing::error!`) and counted in `write_failures` while the canonical key is STILL re-indexed; the merge arm of `apply_plans` no longer uses `.ok()` (a synthesis failure and an apply failure are distinct, counted paths). A batch keeps a `consumed` set: a plan touching a key an earlier plan consumed is skipped and counted (`skipped_consumed` logged). | closed in code | gate + existing merge/reindex tests (16/16 integrate consolidate) | `consolidate.rs` |
| **DEF-032 (F03f)** | Decay archive cap: `ConsolidateOptions::max_decay_archive_fraction` (default 0.02, `0.0` disables) — budget max(1, floor(live*frac)); when hit the step stops and logs `decay archive cap reached`. Carried through the shared DTO (`ConsolidateMemoryInput.max_decay_archive_fraction`, validated [0,1], parity test updated). Test `integration_consolidate::test_decay_archive_is_capped_per_run` (20 stale items, frac 0.15 -> exactly 3 archived, 17 live; uncapped run archives the rest). | closed in code | test + gate | `consolidate.rs`, `mcp/src/tools.rs`, `server/tests/consolidate_parity.rs` |
| **DEF-032 (F03e)** | Compare-and-swap on `metadata.timestamp`: `RedbStore::store_item_if_timestamp` and `archive_item_if_timestamp` check the live timestamp in the same write transaction; consolidation's snapshot rewrites (lexical + semantic merge, LLM merge, rescore, type inference, #conflict tag, decay archive, archive plans) pass the snapshot timestamp, skip the whole operation on mismatch and count it in `ConsolidationReport::skipped_stale_snapshot` (also in REST DTO and the job summary `skipped_stale`). Tests `integration_timestamp_cas` (4). | done (2026-12-17) | stale snapshot refused, fresh body survives, equal timestamp accepted; `cargo xtask gate` | roadmap WP-1 |

### 2026-12-16 (NEED-015 closed — MCP mirrors the REST surface)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **NEED-015** | MCP tools added for the 11 REST routes that had no tool: `get_item` (GET items/*key), `delete_item` (DELETE items/*key, archive), `related_memory` (GET related), `graph_context` (+scope validation), `graph_node`, `graph_path`, `graph_topics`, `graph_stats` (cfg entity-graph), `code_files`, `code_facts` (validates paths, deserialises FileFactsUpdate), `code_purge` (cfg code-index). New mcp feature `code-index` (forwards to core, depends on entity-graph), enabled in the server dependency. New test `crates/mcp/tests/need015_tools.rs` (3/3 with --all-features: get/delete/related round-trip incl. archived-invisible control; graph tools incl. bad scope + missing node errors; code files/facts/purge). | closed | test + gate | `crates/mcp/src/tools.rs`, `crates/mcp/Cargo.toml`, `crates/server/Cargo.toml` |
| **NEED-015 note** | The Hermes stdio bridge `~/.hermes/hooks/agent-memory-mcp.py` (mcp__agent_memory__*, 7 tools) already has `get`; the missing `get`/`delete`/`related`/graph-context/navigation/code were the amem `/mcp` (rmcp) surface, now mirrored. |
| **F25 (context)** | `cargo check -p agent-memory-mcp` alone (no entity-graph) still fails on the cfg'd `#[tool]` methods — pre-existing gate blindness (workspace tests always unify features). Open under gate repair (proposal 9). |

### 2026-12-16 (F25 part 1 — feature combinations compile and the gate checks them)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **F25 (combos)** | `cargo check -p agent-memory-mcp` without `entity-graph` failed: rmcp's `#[tool_router]` expands a reference to every `#[tool]` method in its impl block, so cfg-gated tools (graph_lane, new graph/code tools) broke the macro. Fix: three named routers merged in `new()` — `#[tool_router(router = tool_router_core)]` (always), `tool_router_graph` (cfg entity-graph), `tool_router_code` (cfg code-index) with the per-method `#[cfg]` removed from inside them; `validate()`'s llm_config check gated `#[cfg(feature = "llm")]`. xtask `features` now runs 9 per-package `cargo check` feature combinations (core/mcp/server: none, entity-graph, code-index) and reports `ok|RED combo` — it caught the second defect (`llm_config` field) on its first run. All 9 green. | closed | `cargo xtask features` = OK with 9 `ok combo` rows | `crates/mcp/src/tools.rs`, `xtask/src/features.rs` |

### 2026-12-16 (F05 + F06 — derived indexes survive writes and stops)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **F05a** | Recalibration opens the HNSW write journal (`vector.begin_rebuild()`) BEFORE listing/embedding all keys (minutes), so writes in that window are replayed instead of lost. | closed | gate; F05 test | `memory.rs` (recalibration block) |
| **F05b** | Runtime tombstone rebuild uses RAW vectors: new trait method `VectorBackend::maybe_rebuild_from(raw)`; `HnswBackend` implements it (live keys from the snapshot, `begin_rebuild()` opened before the raw read, rebuild from raw f32 — not dequantized side map; the cache dump hashes then match the stored vectors); consolidate calls `vector.begin_rebuild()` + `store.all_vectors()` + `maybe_rebuild_from`. Test `runtime_rebuild_uses_raw_vectors` (5 inserts, 4 removes → rebuild true, live key found). | closed | test + gate | `vector/backend.rs`, `vector/hnsw_backend.rs`, `consolidate.rs` |
| **F05c** | Concept graph rebuild journal-and-replay: `ConceptGraph` gains `rebuilding: AtomicBool` + `rebuild_journal: Mutex<Vec<RebuildOp>>`; `index_item`/`remove_item` push their op INSIDE the same write-lock section as the mutation when a rebuild is in flight; `begin_rebuild()` is called by `build_concept_graph` BEFORE the item snapshot; `rebuild_from_items` replays the journal onto the new graph inside the swap's write lock and closes it. Test `concept_graph_rebuild_replays_writes_during_the_window` (insert + removal during the window both reflected). | closed | test + gate | `graph.rs`, `memory.rs` |
| **F06a** | Graceful shutdown: `axum::serve(...).with_graceful_shutdown(shutdown_signal())` (SIGTERM/SIGINT), then `memory.flush()` (tantivy final commit + usage) before exit — restarts no longer drop up to 64 docs / 500 ms of writes. | closed in code | gate; deploy restart log shows `shutdown: flush done` | `server/src/main.rs` |
| **F06b** | Fulltext integrity: `FulltextIndex::doc_count()` + `stamp_version()`; the version is stamped AFTER the repopulate commit (never in `open_or_create`); at boot, when no reindex is required, a `doc_count < live keys` deficit is repopulated from ITEMS with a warning. Test `fulltext_reports_docs_and_stamps_after_repopulate`. | closed | test + gate | `fulltext.rs`, `memory.rs` |

### 2026-12-16 (flake #3 under gate load — DEF-033)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **DEF-033 (open, flake)** | Gate #62: `integration_concept_graph_flag::retrieval_is_identical_with_and_without_the_graph` failed once under the gate's parallel load — same keys, RRF score 0.016129 (rank 2: 1/62) vs 0.015873 (rank 3: 1/63) for `s5r/a`, i.e. two BM25-tied items ordered differently between the two stores. Passed 3/3 standalone. Not loosened. Suspect a tie broken by HashMap iteration order; settle by finding the tie-break in the BM25/fusion sort and making it deterministic (key sort as the last comparator). | open | reproduce under parallel test load; fix tie-break deterministically | gate62 log |

### 2026-12-16 (F06a verified live; binary-target logs were filtered — DEF-034)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **DEF-034** | Found while verifying F06a live: the shutdown handler ran (exit code 0 on SIGTERM) but its lines never reached the journal — `DEFAULT_FILTER` listed only `agent_memory_server`/`agent_memory_core`, while `crates/server/src/main.rs` logs under the BINARY target `amem`. Every `tracing::info!` in main.rs (startup lines included) had been silently filtered. Fix: `amem=info` added to `DEFAULT_FILTER`. Verified locally: SIGTERM -> `shutdown: signal received` -> `shutdown: draining done...` -> `shutdown: flush done`, exit 0. | closed | local SIGTERM run prints the three shutdown lines; live restart journal shows them | `logging.rs`; `/projects/_tmp/amem-shutdown-check.sh` |

### 2026-12-16 (F07 + F08 + F09 — code-index correctness, billing visibility, CLI guards)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **F07a** | `try_parse_rust` returns the syn error; `index_repo` and `collect_updates` keep/skip the file (previous facts + old sha kept locally so the next run retries; the remote delta omits the file) instead of stamping empty facts. Test `an_unparseable_file_keeps_its_previous_facts`. | closed | test + gate | `codeidx/src/lib.rs`, `code_index.rs` |
| **F07b** | `finish_index` rewrites a changed file's existing ENTITY/RELATION rows (insert overwrites by key), so `@ file:line` descriptions stop going stale. Test `a_changed_file_rewrites_its_symbol_descriptions` (moved symbol -> `:4`). | closed | test + gate | `code_index.rs` |
| **F07d** | `code_index_apply` serializes (process-wide Mutex inside the block_in_place) so two concurrent POSTs for one repo cannot compute deltas against the same stale state. | closed | gate | `memory.rs` |
| **F08a** | LLM client: reads up to 512 B of the error body (status + snippet in the error); aborts immediately on 402/403 or a 429 whose body mentions quota/credit/payment/limit (no retry); honours `Retry-After` (capped 60 s) on retryable 429/5xx. Test `llm_payment_refusal_aborts_with_the_body` (raw TCP: 402 + body, one request only, <2 s). | closed | test + gate | `llm/mod.rs` |
| **F08b** | Drain requires `--limit` (no default; 0 = all, explicit). Lease carries a nonce: drop removes the file only if it still holds our nonce; a heartbeat thread refreshes the mtime every TTL/3 (1 s slices so drop is prompt and joins). Tests `a_lease_taken_over_is_not_removed_by_the_original_holder`, `a_lease_heartbeat_stops_promptly_on_drop`. | closed | tests + gate | `config.rs`, `maintenance.rs` |
| **F09a** | Maintenance subcommands (`load/status/check/drain/import`) lost `env = AGENT_MEMORY_DATA_DIR`; `load/import/drain` refuse when `--data-dir` resolves to the serving store (top-level `--data-dir`) unless `--i-know-this-is-the-live-store`. Config tests `drain_requires_an_explicit_limit_and_data_dir`, `import_and_load_take_the_live_store_confirmation_flag`. | closed | tests + gate | `config.rs`, `entity_graph_cli.rs`, `main.rs` |
| **F09b** | `backup_store_file` (core): copies `agent-memory.redb` to `<data_dir>/../amem-cli-backups/<ts>/` and verifies the copy's sha256 before the write; called by `run_load` and `run_import` (refuses on mismatch). Test `backup_store_file_copies_and_checksums`. | closed | test + gate | `maintenance.rs`, `entity_graph_cli.rs` |
| **F09c** | `metrics --backfill` moves an existing output to `<path>.old-<ts>` before writing (never truncates the live series; refuses if the move fails). | closed | gate | `metrics_backfill.rs` |
| **F09 remaining** | Graph-nav CLI still takes its own `--data-dir` (env unset) instead of the global one — read-only commands, left for the next pass. | open | - | - |

### 2026-12-16 (disk at 100% mid-gate — freed 90 GB through the approved tool; DEF-035)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **INCIDENT (disk 100%)** | Gate #66 failed at test-compile with `No space left on device`. Frozen at 100 % (4.7 MB free). Freed through `disk-janitor/scripts/safe-remove.sh --apply --age 24h`: `/projects/_tmp` 1 048 557 files -> 26 GB; `/projects/pi-improved/_tmp` 16 201 926 files -> 64 GB. Now 90 % (61 GB free). Gate #67 then ran and passed. |
| **DEF-035** | `safe-remove.sh --selftest` reports `FAIL: allowed /projects/demo-repo/target` (14/15) because `must_refuse` runs against a directory that no longer exists (targets are shared in `_cache/targets`); a refusal test that depends on the filesystem state must instead point at a path that exists (e.g. a fixture created by the selftest). Open — not touched. |
| **disk hogs observed** | `/projects/_cache/targets` 194 GB and `/projects/_cache/sccache` 11 GB (both refused by `safe-remove` by design; `disk-guard` has no step for them), `/projects/pi-improved/_tmp` 106 GB before sweep, `/root` 47 GB. The shared target grows by ~20 GB on a full gate cycle (rebuilds both profiles), so disk needs a policy decision on pruning it. |

### 2026-12-16 (DEF-033 root cause and fix — same test, no tolerance change)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **DEF-033 (closed)** | Second occurrence (gate #69): `s5r/c` scores 0.016393418949910366 vs 0.016393437362271883, |Δ|=1.8e-8 (1.1e-6 relative — just past the 1e-6 tolerance) with the vector lane pinned out. Root cause: tantivy BM25 scores are f32 summed PER SEGMENT; the two stores commit in the background at different times while seeding, so the same documents landed in different segment layouts and the f32 sums rounded differently. Fix: `FulltextIndex::merge_to_one_segment()` + `AgentMemory::compact_fulltext()`; the test merges both stores to one segment after `flush()` (deterministic layout) and the 1e-6 relative assertion is untouched. Standalone 3/3 green. | closed | test x3 green | `fulltext.rs`, `memory.rs`, `integration_concept_graph_flag.rs` |

### 2026-12-16 (telemetry switch — operator: "a telemetria é importante, podemos te a opção de usá-la ou não")

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **OPS-021** | `AGENT_MEMORY_TELEMETRY=0|false|off|no` makes `store_insight` accept a telemetry row (`workspace/activity/...`) with HTTP 200 but NOT store it (no embed, no index, no graph); default enabled. Always-compiled module `core::telemetry` (no feature gate — the combo check caught the first version inside the gated `entity_graph_nav`). `/v1/health` reports `flags.telemetry_enabled`. Existing rows untouched. Test `telemetry_switch_stops_storing_telemetry_rows`. | closed | test + gate | `telemetry.rs`, `memory.rs`, `health.rs` |

### 2026-12-16 (shared cargo target pruned — operator: "do the cleaning")

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **INCIDENT follow-up** | Operator approved pruning the shared target. Deleted files older than 2 days under `/projects/_cache/targets` (280 838 files): 58 GB -> 107 GB free (91% -> 83%). Manifest: /projects/_trash/clean-shared-target-<ts>/MANIFEST.txt. Guard: exact path check, refuses while cargo/rustc alive. `_cache/sccache` (11 GB) kept on purpose. |

### 2026-12-16 (gate repair, proposal 9 continued — F25 items 3, 7, 10, 11)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **F25.7** | dead-code audit skips `/_tmp/` paths (a scratch .rs written by a test could turn `ci` red on a file the build never compiles). | closed | gate | `xtask/src/dead_code.rs` |
| **F25.10** | anti-vacuity now requires four landmarks in the `--all-features` run: `entity_reader::tests::`, `tests/need015_tools.rs`, `tests/integration_concept_graph_flag.rs`, `tests/the lease/backup, code-index parse, llm refusal and telemetry-switch suites`; any missing one blocks with reason=anti-vacuity. | closed | gate | `xtask/src/test_task.rs` |
| **F25.11** | `gate` now also runs `dead-code` and `falsify` (after `features`); `ci` now also runs `features`. `canary` stays gate-only on purpose (it needs the live service; a service outage must not block commits). | closed | gate | `xtask/src/main.rs` |
| **F25.3** | threaded race test `concurrent_writes_during_rebuilds_are_never_lost` (integration_derived_index_integrity.rs): a writer indexes 300 items while a rebuilder snapshots/rebuilds the concept graph 25 times; every item must be present after the final rebuild. Two test-side lessons paid: the record list must be pushed BEFORE indexing, and tokens with 3+ digits are dropped by the graph's shape filter (use letter suffixes). 3/3 green. | closed | gate | `crates/core/tests/integration_derived_index_integrity.rs` |
| **F25 remaining** | item 2 (auth matrix) already satisfied by `crates/server/tests/auth_matrix.rs` (19 route families + /mcp without token). Open: item 4 (failure injection ENOSPC), item 5 (xtask tests calling the real function), item 6 (features judges the FIRST binary found; canary vs HEAD design), item 9 (real-embedder examples never run). | open | - | - |

### 2026-12-16 (Opus improvements analysis — Part 4 of the review; NOT applied, awaiting operator)

Report: `/projects/_tmp/amem-opus-fullreview-20261216/opus-improvements-plan-20261216T1800Z.md` (Part 4 from line 501;
session 8001466e resumed, claude-opus-5-5, 8 turns, $12.76). Brief premise stale: HEAD is `6a33aa7`, not `22a1caf`.
- Improvements I-01..I-17 (top 5: I-01 telemetry tier instead of on/off; I-02 in-service budgeted entity extraction;
  I-03 single context call with character budget; I-07 honest health + /v1/status + I-08 consolidation dry run;
  I-05 blast radius with I-04 code<->knowledge mentions in readers).
- Experiments R0..R5 pre-registered (R0: gold set 24 -> >=40 questions first; R1 telemetry out of candidate pools; R2
  topic filter before cut; R3 RRF k/weights sweep; R4 llama.cpp reranker; R5 clean hook query).
- Retire/simplify S1..S6 (concept graph off telemetry; eval-only graph_lane modules; Qdrant stub; int8 side map;
  client/eval/grade_gate gated; three write verbs -> one put mode).
- First action proposed: R0 + M4 (per-stage timers in store_insight), ~half a day, no paid calls.

### 2026-12-16 (Opus full review 13:25Z — proposal 7: M4, O2, O1)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **M4** | Per-stage timers in `store_insight` (`WriteTimings`: embed/redb/hnsw/fulltext/graph/total + telemetry flag; ring of 2048, `write_timings()`/`clear_write_timings()`), plus `examples/write_stage_timers.rs` (200 hook-shaped ledger writes, graph on/off, p50/p95). Result: **redb** is the stage (p50 4.5 ms, p95 6.7-7.3 ms > 5 ms); hnsw ~20 us, fulltext ~90 us, graph 0 for telemetry after O1. Table: `docs/ops/WRITE-STAGE-TIMERS-2026-12-16.md`. | closed | example prints the table; tests `write_stage_timings_are_recorded` | `memory.rs`, `examples/write_stage_timers.rs` |
| **O2** | `flush_usage_deltas` takes the pending map OUT of the mutex (`mem::take`) and does the read+write I/O with the lock released; on any error `merge_usage_deltas_back` sums the taken deltas back (newest timestamp wins). Unit test `merge_back_sums_counts_and_keeps_the_newest_timestamp`. | closed | unit test + gate | `memory.rs` (`usage_flush_tests`) |
| **O1** | Telemetry (`workspace/activity/...`) is kept out of the concept graph: filtered in `build_concept_graph`, `store_insight`, archive/remove, upsert (remove+index) and consolidation's three `remove_item` sites. No search-ranking effect (the concept graph is read only by `/related`). Test `telemetry_stays_out_of_the_concept_graph` (live write + rebuild). | closed | test + gate | `memory.rs`, `consolidate.rs`, `tests/integration_write_path_telemetry.rs` |
| **O7/O8 (pending gate)** | Telemetry out of the vector/BM25 candidate pools is a RANKING change — NOT applied; waits for M5 (gold set, hits >= 15/24, lost <= 1, gained >= lost) / R1. | open | M5/R1 | - |

### 2026-12-16 (Opus full review — O4: graph-lane / graph-context indexing)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **O4a** | `entity_reader::finish_context` no longer clones every matching `EntityRecord`: the match loops (both `context_for_query` and `context_for_query_indexed`) collect `MatchedRef<'_>` and the clone happens only for the top `ReaderConfig::max_entities` after ranking. Identical output (parity/entity tests green). | closed | tests + gate | `entity_reader.rs` |
| **O4b** | `EntityGraphSnapshot` gains `corpus_by_key: HashMap<String, usize>` (normalised name -> index in corpus_entities, built once at boot) and `graph_lane_run_indexed_with` takes `Option<&HashMap<String, usize>>`: the lane no longer rebuilds a 13k-entry BTreeMap of normalised names per request. Callers without an index (tests/examples) keep the fallback path. Tests `integration_graph_lane` 35/35, `integration_graph_derived` 5/5. | closed | tests + gate | `entity_snapshot.rs`, `graph_retrieval.rs`, `memory.rs` |
| **O4c (deferred, critical comparison)** | The report also proposes pre-ranking candidates on pure fields and hydrating only the top 3·k from redb. That CHANGES what can enter the top-k (importance/timestamp are only known after hydration) and the improvements plan (R0/R1) demands a measured gold-set bar before any ranking-affecting change — so this part is NOT applied; it needs a gold-set measurement on a copy. | open | gold-set measurement | - |
| **O5/O6 (next)** | Code-index no-op digest (O5) needs the client digest on the wire (REST/MCP field) — a protocol change; O6 (send only changed CodeFileStates) is the protocol half of it. Planned as the next block. | open | - | - |

### 2026-12-16 (Opus full review — O5, O6: code-index no-op digest and changed-states writes)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **O5** | Per-repo tree digest (`code_index::tree_digest`: sha256 over sorted `path\tsha\textractor` lines) stored in the META table (`code_digest/{repo}`, `code_repo_digest`/`set_code_repo_digest`). The remote client (code_cli) sends `digest` in the POST body; `FactsRequest` and MCP `CodeFactsInput` accept an optional `digest`; `apply_file_facts_digest` returns immediately (`skipped_write`, `source = "remote-digest-hit"`) when updates/deleted are empty and the digest matches the stored one — before CODE_FILES scan, decode and graph build. Server recomputes and stores the digest after every apply. Test `o5_digest_hit_short_circuits_and_o6_only_changed_states_are_written` (hit + wrong-digest control). | closed | test + gate | `code_index.rs`, `redb_store.rs`, `routes/code.rs`, `mcp/tools.rs`, `code_cli.rs` |
| **O6** | `finish_index` writes only the `CodeFileState` rows of files whose sha/extractor changed (or are new/deleted) — `write_states` — instead of all states of the repo; `IndexReport.states_written` reports the count (2 cold, 1 on a one-file edit). Test above. | closed | test + gate | `code_index.rs` |

### 2026-12-16 (xtask completion: lint-files ratchet, deps-check, doc-drift-check)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **OPS-022 (xtask)** | amem's xtask gained the checks the other workspaces carry: `lint-files` (450-line file ratchet — physical lines under crates/, baseline `docs/ops/LINE-LIMIT-BASELINE.tsv` with the 42 current offenders, `--update-baseline` refuses raises, `--report` shows effective lines), `deps-check` (DAG: core <- mcp <- server, no upward dependency, normal or dev), `doc-drift-check` (backticked repo paths in HANDOFF.md must exist — it caught 3 retired deploy/ scripts and they were corrected). All three run in `ci` and `gate`; falsify now proves each of them can go red (planted defect, restored byte for byte). | closed | `cargo xtask falsify` OK for 6 gates; gate green with the baseline | `xtask/src/{file_size,lint_files,deps,doc_drift,falsify,main}.rs`, `docs/ops/LINE-LIMIT-BASELINE.tsv` |
| **450-line compliance (open)** | 42 `.rs` files in amem are over 450 lines (baseline lists them). They are now frozen (cannot grow); splitting them to empty the baseline is the next block. demo-repo has 0 files over the limit. | open | baseline empty | `docs/ops/LINE-LIMIT-BASELINE.tsv` |

### 2026-12-16 (DEF-036 — flake under gate load; test_task runs --no-fail-fast)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **DEF-036 (open, flake)** | Gate #83: `integration_persistence::test_search_survives_restart` failed under the gate's parallel load — top score moved 0.031054 -> 0.029380 (5.7%, threshold 5%) across restart; passes 3/3 standalone. The failing binary also stopped `cargo test` before later binaries ran, so the anti-vacuity landmark for tests/need015_tools.rs was missing (the check did its job). `test_task` now passes `--no-fail-fast` to both runs so every binary reports even when one fails. The score-band flake itself stays open (root cause not yet established; not loosened). | open | reproduce under parallel load; find the score-band source | gate83 log Triage 2026-12-17: the 5.7 % top-score move across restart is the fused score reacting to a vector-lane rank slip after the non-deterministic HNSW rebuild (DEF-019/NEED-013 class; RRF is discrete in rank), not a decay effect — closure follows the deterministic rebuild; not loosened. | open |

### 2026-12-16 (450-line compliance part 1: tests and evict_probe split)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **450-line (part 1)** | 13 integration test files over 450 lines folded into `tests/<name>/main.rs` + `partN.rs` (each <=420): integration_graph_lane, integration_consolidate, integration_fulltext_key_terms, code_index, integration_synthesis, integration_evict, integration_catalog_upsert, integration_usage_retention, integration_persistence, integration_graph_lane_surface, integration_entity_graph_surface, http_smoke, health_identity. `[[test]]` path lines updated; `mod test_support` uses `#[path = "../test_support.rs"]`; code_index/main.rs keeps its inner `#![cfg(...)]` at the top. `examples/evict_probe.rs` includes `examples/evict_probe/helpers.rs` (same module scope). Baseline 42 -> 28 (remaining: src files + examples/entity_grade.rs). | in progress | baseline empty | `docs/ops/LINE-LIMIT-BASELINE.tsv` |

### 2026-12-16 (450-line compliance part 2: src files; DEF-037)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **450-line (part 2)** | 25 src files split into thin file + `include!` parts (`*_parts/partNN.rs` <=430): codeidx/lib, client, code_index, condense, entity_graph, entity_graph_nav, entity_reader, eval, fulltext, grade_gate, graph_lane, graph_lane_paired, llm/mod (submodule decls kept in the main file), llm/validator, maintenance, memory, redb_store, types, mcp/tools, server/config, server/metrics, graph, graph_retrieval, search, synthesis (their inline `mod tests` moved to `<stem>/tests/mod.rs` + parts), vector/hnsw_backend (trait impl kept whole; `rebuild` body extracted to `vector/hnsw_backend_parts/rebuild.rs`). Baseline now 2 files: `crates/core/src/consolidate.rs` (774-line fn) and `crates/core/examples/entity_grade.rs` (738-line main) — hand refactor next. | in progress | baseline empty | `docs/ops/LINE-LIMIT-BASELINE.tsv` |
| **DEF-037 (flake)** | `integration_concept_graph_flag::retrieval_is_identical_with_and_without_the_graph` failed under parallel load (gates #96, #98, #104, #110). Root cause 2026-12-17: the two stores were seeded with `Utc::now()` sequentially — the first store's flush+compact_fulltext sat between them, so under load the second store's items were seconds newer; retrieval multiplies the BM25 score by wall-clock temporal decay `0.5^(age_days/half_life)`, giving 1.04e-6 relative difference (just over the 1e-6 tolerance). Fix: both stores seeded with ONE shared timestamp (`seed_at`); assertion unchanged. 3/3 isolated + gate. | fixed (verifying in gate) | same test under gate load | roadmap WP-4 |

### 2026-12-16 (450-line compliance complete — baseline empty)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **450-line (done)** | `crates/core/src/consolidate.rs`: `consolidate` (774 lines) reduced to 433 by extracting `lexical_duplicate_merge` (Step 1), `detect_and_validate_conflicts` (Step 2, async, returns Result) and `finalize_consolidate` (Step 5/6 + archive overwrite delta) into `consolidate_parts/`; the file itself became a thin include! file with six packed parts. `crates/core/examples/entity_grade.rs`: 417 lines, includes `entity_grade/setup.rs` (items + `parse_cli`, `harness_sanity`, `population_table`) and `entity_grade/tail.rs`. `lint-files --update-baseline` reports over_limit=0, baseline empty. | closed | baseline empty, gate green | `docs/ops/LINE-LIMIT-BASELINE.tsv` |

### 2026-12-16 (documentation overhaul + publication readiness)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **DOCS-001** | Exhaustive documentation pass before GitHub publication: README rewritten (current capabilities, config, surfaces, gate, docs map, status), AGENTS.md rewritten (450-line hard rule, test layout, 13-task gate, falsification, doc rules), CLAUDE.md reduced to a pointer, HANDOFF.md replaced by a short current handoff (old 1 159-line handoff archived at `docs/ops/HANDOFF-ARCHIVE-2026-12-16.md`), `docs/INDEX.md` regenerated as an exhaustive catalogue with status labels (ops 32, 04-development 8, 01-research, root, specs), new `docs/ops/PRODUCTION-READINESS-2026-12-16.md` (proven-robust evidence, ranked blockers with closure criteria, attack order, publication decisions), new `docs/ops/XTASK-AND-GATE.md`, crate READMEs rewritten plus new `crates/codeidx/README.md` and `xtask/README.md`, PLAN.md banner (historical), ARCHITECTURE.md banner + index pointer, MIT LICENSE added, 86 MB `.fastembed_cache` model blobs untracked from the index; `doc-drift-check` now also validates every relative markdown link in the repo (150 links checked). | done | doc-drift ok, 0 broken links, audit 0 blockers | `docs/INDEX.md`, `docs/ops/PRODUCTION-READINESS-2026-12-16.md`, `xtask/src/doc_drift.rs` |
| **PUB-001** | GitHub publication decisions owned by the operator: history rewrite vs fresh history (214 commits authored by a tool name, 30 commit lines naming tools, 86 MB blob in history), private paths/tool names in dated docs (98/130 files), LICENSE holder confirmation. | open — operator decision | explicit decision recorded | audit 2026-12-16 (`public-repo-audit.sh`) |
| **ARCH-001** | Proposal: extract the graph subsystem (entity/concept/code graph + graph lanes + graph tables) into its own crate `agent-memory-graph` depending on core, with core exposing graph hooks/seams; sequence after publication and the blocker fixes. | proposed | DAG core <- graph <- mcp/server; features preserved; tests moved | PRODUCTION-READINESS §4 |

### 2026-12-17 (context optimisation gaps, DEF-038 root cause)

| id | title | state | verify | doc |
|---|---|---|---|---|
| **DEF-038** | root cause found and watchdog fixed (see row above) | in progress | nightly run | roadmap WP-2 |
| **NEED-017** | OPT-1/OPT-2: measure token savings of injection; adaptive per-turn budget | open | A/B report with bar set beforehand | `docs/ops/CONTEXT-OPTIMIZATION-GAPS-2026-12-17.md` |
| **NEED-018** | OPT-3/OPT-4/OPT-6: drain extraction (coverage 35.8 %, freshness 2.7 %), graph lane +0.44 vs +0.50 bar, missing graph blocks (14 % firings) | open | coverage ≥ 80 %, lane ≥ bar, graph=yes ≥ 95 % | same |
| **NEED-019** | OPT-5/OPT-9: `amem.json` config and generic multi-agent integration guide (MCP/REST; hooks stay scripts) | open | config show/check tests; one real non-Hermes client | same |
| **NEED-020** | OPT-8/OPT-10: concept-graph footprint budget (1.1 GB RSS, 6.3 M edges) and memory-reuse metrics | open | RSS budget met; one reuse metric | same |
| **OPS-024** | OPT-7: consolidation runs in the binary (`amem job consolidate` done, `amem-consolidate.service` in deploy/systemd); health reports consolidation state during a pass | in progress | nightly run + health probe during pass | same |

### 2026-12-16 (production-ready roadmap, DEF-038, refactor plan)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **DEF-038** | Nightly consolidation failing (`consolidate HTTP 000000`, 0-byte bodies; no consolidation.log since 2026-10-31). **Root cause found 2026-12-17:** the Hermes cron `amem-write-watchdog.sh` probed the write path without a bearer token → 401 treated as a dead write path → after the 2 h boot budget it restarted the healthy service every ~2 h; the 05:00:21 restart hit 17 s into the nightly pass (SIGTERM → 90 s shutdown → SIGKILL). Watchdog patched 2026-12-17 (sends bearer; 401/403 = auth error, no restart). `amem job consolidate` implemented in the binary (rotation, summary, error-body retention, exit codes, 7 tests incl. the HTTP 000 path) and wired to `amem-consolidate.service`; remaining: deploy the new unit, observe one nightly run, consolidation state in health; WP-2. | in progress | one full nightly run in consolidation-summary.log + health green | QUEUE-MASTER / roadmap WP-2 |
| **ROADMAP** | `docs/ops/PRODUCTION-READY-ROADMAP-2026-12-16.md`: WP-0 docs/publication (done, operator decisions open), WP-1 DEF-032e CAS, WP-2 DEF-038 nightly consolidation, WP-3 NEED-003/DEF-004 drain, WP-4 retrieval determinism/flakes, WP-5 concept-graph budget, WP-6 ops hygiene, WP-7 crates refactor. | open | each WP closure verification | roadmap doc |
| **ARCH-002** | `docs/04-development/2026-12-16-functional-modules-refactor-plan.md`: extract `agent-memory-llm` (≈1.9k lines) and `agent-memory-graph` (≈9.2k lines, ARCH-001), move the eval/grade_gate harness out of the runtime library, with seams (GraphHooks, table registration), R-0..R-8 steps, risk register. | proposed | gate green per step; DAG core ← {graph,llm} ← {mcp,server} | refactor plan doc |

### 2026-12-16 (review tracking: triage rows for unverified plan items)

| id | what | state | criterion | evidence |
|---|---|---|---|---|
| **DEF-039** | (F15) `upsert_insight` read → `embed().await` → write race: two concurrent upserts of one key can lose a merge | open | a test with two concurrent upserts proves the merge is preserved (or the write is refused/retried) | tracking doc F15 |
| **DEF-040** | (F18) prompt templates filled with sequential `.replace()`: `{content_b}` inside item A's text receives item B's content | open | single-pass substitution on the template; test with a placeholder-looking body | tracking doc F18 |
| **DEF-041** | (F22) concept graph `remove_item` is not the inverse of `index_item` (retired hubs skipped on insert, removed on remove) | open | property test: index then remove restores the node/edge multiset | tracking doc F22 |
| **DEF-042** | (F13) lock poisoning after a panic can wedge the service (graph inner / fulltext writer / HNSW locks) | open | poison-safe lock helper or documented recovery; test with a poisoned lock | tracking doc F13 |
| **OPS-023** | Triage the unverified measurements M3, M9, M10 and O4/O9: run or drop with a recorded reason | open | each id has a result or a drop note in `REVIEW-TRACKING-2026-12-16.md` | tracking doc |
| **NEED-016** | (S2) Improvements plan I-01..I-17 and experiments R0–R5: backlog behind the production-ready roadmap; pick next when WP-1..WP-6 close | proposed | each chosen item gets its own row | `docs/ops/REVIEW-TRACKING-2026-12-16.md` |

### 2026-12-17 (WP-3 progress: coverage in health, drain robustness confirmed)

| id | title | state | verify | doc |
|---|---|---|---|---|
| **NEED-003 (WP-3 steps 2+4)** | `/v1/health` now reports `graph_coverage`: `knowledge_items`, `covered_knowledge_items`, `ratio`, `telemetry_items` (or `available:false`); `GraphStats` gains `covered_knowledge_items`. Drain robustness confirmed in the minimal runner: a failed/truncated item writes an error CacheRecord and the loop continues; `ok_keys` counts only successful records, so failed items stay pending and are retried — no silent loss. Test `health_reports_extraction_coverage_when_graph_serves`. | in progress (step 3: real drain run pending) | coverage in health; drain completes zero lost | roadmap WP-3 |
| **NEED-003 (WP-3 step 3)** | Run the drain to completion (copy, then live within the idle window): ~2 543 knowledge items uncovered (4 043 knowledge − 1 500 covered); LLM cost, operator window. | open | coverage from health rises; zero error records left unexplained | roadmap WP-3 |

### 2026-12-17 (NEED-019: amem.json + generic agent guide)

| id | title | state | verify | doc |
|---|---|---|---|---|
| **NEED-019** | `amem.json` config file (all env vars; flag > env > file > default; unknown keys/relative data_dir refused; secrets inline or env; redacted), `amem config show|check`, global overrides for allowed_hosts/telemetry/llm key (env still wins), `deploy/amem.json.example`; docs `CONFIG.md` + `AGENT-INTEGRATION.md` (any MCP HTTP client/REST caller; hooks remain Hermes scripts) | done | 7 config_file tests + gate | CONFIG.md / AGENT-INTEGRATION.md |

### 2026-12-17 (jobs in the binary: canary; config live)

| id | title | state | verify | doc |
|---|---|---|---|---|
| **OPS-024 (canary)** | `amem job canary` added to the binary (health identity + graph capability, graph-context with entities, graph-lane, graph topics; `ok`/`RED` rows; exit 0/1; env AMEM_URL/AMEM_TOPIC/AGENT_MEMORY_TOKEN); live run green (5 entities, 3 graph-lane items, 170 topics). Remaining jobs to port: backup, no-loss-gate, consolidate-health. | in progress | `amem job canary` green on the deployed service | README |
| **NEED-019 (host)** | Host `amem.service` migrated to `ExecStart=... --config %h/.config/amem/amem.json` (secrets in the 0600 file; FASTEMBED_CACHE_DIR stays an env line; unit backup amem.service.bak-20261217T154408Z); verified: config check OK, health ok, graph serving, graph-context 200 with token, 401 without. | done | live checks | CONFIG.md |

### 2026-12-17 (jobs in the binary: consolidate-health)

| id | title | state | verify | doc |
|---|---|---|---|---|
| **OPS-024 (consolidate-health)** | `amem job consolidate-health [--baseline]` added (absolute failed-pass / provider-down / synthesis conditions; 3x baseline for false_pos, lint_issues, plans_held; baseline written every run; exit 0/1/2); unit `amem-consolidate-health.service` + timer Unit switch; scripts archived. Tests 6. Remaining: backup, no-loss-gate. | in progress | job tests + live | README |

### 2026-12-17 (jobs in the binary: no-loss-gate)

| id | title | state | verify | doc |
|---|---|---|---|---|
| **OPS-024 (no-loss-gate)** | `amem job no-loss-gate` added (stale-store size guard, scratch copy of redb+fulltext+llm-config, real retrieval probe via FastEmbedEmbedder, threshold 0.17, exit 0/1/2/3, log+summary). Unit `amem-no-loss-gate.service` + timer Unit switch; scripts archived; amem-no-loss-probe retired. Remaining job: backup. | in progress | job tests + live run | README |

### 2026-12-17 (jobs in the binary: backup — all scheduled jobs now in the binary)

| id | title | state | verify | doc |
|---|---|---|---|---|
| **OPS-024 (backup)** | `amem job backup [--verify|--list|--verify-only GEN]` added; unit `amem-backup.service` + timer Unit switch (--verify); scripts archived. All scheduled jobs are binary subcommands. | done | job tests + gate | README |

### 2026-12-17 (Opus review — injected context quality, performance, codebase insertion, paper candidates)

| id | title | state | verify | doc |
|---|---|---|---|---|
| **OPS-025** | Opus deep analysis filed: `docs/ops/OPUS-REVIEW-context-quality-paper-2026-12-17.md` (session dd22c20a, 75 turns, $5.35; stored in amem keys `amem/review/context-quality-paper-2026-12-17/{manifest,part-001..004,next-actions}`). Blockers: vacuous queries 47.5%, telemetry 60.8% of injected slots; major: recency dominance, graph header cites +0.44 (true order-averaged +0.375, lane-h1 +0.075), hook latency 1.3-1.9 s, MCP 16 tools not 19, code graph empty in prod. Next: M0 instrumentation, task-anchored query, hook telemetry exclusion, graph header/default decision, register 3 MCP tools, topic-agnostic read, measurement hygiene; papers P1 (deployed push-memory study) and P2 (order-balanced judged gates). Analysis only — nothing authorised. | open | operator to read summary and pick decisions (graph default, M0) | OPUS-REVIEW-context-quality-paper-2026-12-17.md |

### 2026-12-17 (queue from Opus context-quality review — autonomous work plan)

| id | title | state | verify | doc |
|---|---|---|---|---|
| **OPS-026** | M0 instrumentation: hook logs `qclass`, `keys`, `tel_slots`; server `X-Amem-No-Track` scope done (d8bcaca); remaining: export Hermes per-request tokens by task (hermes-agent not editable) and retain judge raw readings | in progress | new fields non-zero in access log; no-track read leaves usage counters unchanged | OPUS-REVIEW-context-quality-paper-2026-12-17.md §3.3 |
| **DEF-043** | Vacuous queries: hook searches raw user message (47.5% low-content); task-anchored query (`$GATE_DIR/<task>.query` written only by informative turns; low-content reuses it or skips `low-content-skip`) | done (live; verify new session) | low-content firings produce no new search query; access log qclass | §2.2 D1 |
| **DEF-044** | Telemetry echo: 60.8% of injected slots are workspace/activity/*; hook fetches k=10, drops workspace/activity/*, keeps 3 (`tel_slots` logged) | done (live; verify new session) | tel_slots=0; gold@3 >= 11/24 non-inferior | §2.2 D2 |
| **DEF-045** | Graph header now states +0.375 order-averaged and lane-h1 +0.075; second /graph-context call removed (lane returns relations; fallback only); lane default off pending new arm (operator decision) | done (header/call) / operator decision pending (default) | header text matches docs; one HTTP call fewer | §2.2 D5 |
| **DEF-046** | MCP: 3 NEED-015 tools registered (tool_router_extra) → 19 with both features; `instructions` in initialize; test asserts the count | done (commit d8bcaca, deployed) | tools/list = 19 and matches MCP.md (test) | §0.8 |
| **DEF-047** | Topic blindness: `_all` search topic removes the visibility filter (core `search_with_type`), hook searches `/v1/memory/_all/search`; test: hermes item hidden from workspace and found by `_all`; type filter still applies | done (verify new session) | gold@3 on repaired set includes topic-scoped knowledge | §2.2 D4 |
| **OPS-027** | Measurement hygiene: no-loss gate now reports and enforces BOTH whole-corpus and knowledge-only rates (telemetry excluded from the knowledge denominator; still fails if either > threshold); 3 dead gold keys repaired (topic prefix hermes-host-optimization→hermes-lnx-optimization); gold extended 2026-12-18 to 40 questions (24 curated + 16 traffic-drawn = 40%, each with a live gold key chosen via no-track search on the user's real query). Extended 2026-12-18 to 80 questions (24 curated + 56 traffic-drawn = 70%; all 80 keys resolve live, no duplicate key/question): P2 set ready | in progress | gate report shows both populations; gold has no 404 | §2.2 D8, §7.7 |
| **DEF-048** | Hook latency: single jq parse + one graph call cut the synthetic probe to 250 ms; attribute remaining cost on a real payload and re-measure the live median | in progress | hook median < 500 ms measured on captured payload | §3.1 |
| **DEF-049** | Code graph populated for repo `amem` via remote index (`amem index /projects/amem --base-url ... --repo amem`: 313 files parsed, 9455 rows, 6 symbol kinds); `/v1/code/amem/files` now lists files; other operator repos remain unindexed | done for amem / queued for other repos | at least one repo indexed with files+facts on live service | §0.7 |
| **NEED-021** | Codebase insertion: pull tools `code_symbols`, `code_callers`, `code_impact` added (core `code_impact.rs` pure callers/impact over snapshot; 3 unit tests; MCP surface 22; repo `amem` indexed live). Post-edit impact note done 2026-12-18 (ledger hook queries GET /v1/code/:repo/impact after write_file/patch; pre hook injects once as `[code impact from recent edits]`; synthetic test ok). Harness vs rust-analyzer attempted 2026-12-18 (rustup component rust-analyzer 1.95.0 installed): LSP prepareCallHierarchy works, but callHierarchy/incomingCalls returned [] even for a symbol with 9 references in a 45 s-warmed session, and a references-based oracle gave 1 caller file per file on a quick sample — blocked on a reliable RA oracle (WIP script in /projects/_tmp/amem-context-quality-review-20261217/). Remaining: repo-pack experiment and the RA harness | in progress | experiment with pre-registered bar per §4 | §4 |
| **OPS-028** | Paper P1 protocol authored: docs/ops/PAPER-PROTOCOLS-2026-12-17.md (arms A0-A4, >=40 traffic-drawn tasks, paired metrics, bar: net tokens >=25% at non-inferior success, privacy redaction); running awaits M0 token export + task set | protocol done / run pending | M0 + arms running | §6 P1 |
| **OPS-029** | Paper P2 protocol authored: docs/ops/PAPER-PROTOCOLS-2026-12-17.md (>=80 questions, 2 orders, 2 judges, bootstrap CI, sign test, position bias check, raw readings retained, pre-registration commit mechanic); gold set repaired (24/24 resolve) | protocol done / run pending | fresh run with retained readings | §6 P2 |

### 2026-12-18 (code graph indexed across repos; DEF-050)

| id | title | state | verify | doc |
|---|---|---|---|---|
| **DEF-050** | Remote first index of a large repo exceeded the 64 MiB `/v1/code/:repo/facts` body limit (`pi-improved` → 413). Fixed: client batches updates (4 MiB / 100 files per POST; deletions on the first batch, digest on the last, counters summed); 3 unit tests; live re-run of pi-improved after deploy 2026-12-18 succeeded: 3575 files stored, /v1/code/pi-improved/files non-empty | done | pi-improved indexed | docs/ops/MCP.md |
| **OPS-030** | Code graph populated for `amem` (317 files), `orki-ng` (321), `laya-rs` (62) via remote index 2026-12-18 (`amem index <path> --base-url ... --repo`); `pi-improved` (3575 files) after the DEF-050 batching fix | done for 4 repos | /v1/code/<repo>/files non-empty | QUEUE |

### 2026-12-18 (night verification → specs 35-38 for production ready)

| id | title | state | verify | doc |
|---|---|---|---|---|
| **DEF-052** | LLM enhancer now obeys `llm_max_calls` / `llm_deadline_secs` (budget/deadline skip, never counted as made or as call_failures); job injects defaults 150/1200 without overriding explicit opts; report fields llm_budget_skipped/llm_deadline_hit; consolidate-health recognises them | fixed in tree (spec-35) / observe the 05:00 run | integration_consolidate_budget 3 tests; job::consolidate::tests 8; consolidate_health 7 | `specs/35-nightly-consolidation-completes-within-its-budget.md` |
| **DEF-053** | telemetry excluded from retrieval by default (`retrieve_semantic_with(..., false)`), explicit switch + REST `include_telemetry=1`; `retrieve_for_topic`/`by_tag`/`get_item` controls pass; 3 tests | fixed in tree (spec-36) / verify live knowledge_rate | integration_retrieval_telemetry_exclusion 3 tests; search include_telemetry flag | `specs/36-telemetry-does-not-bury-knowledge-in-retrieval.md` |
| **DEF-051** | coverage_split now counts only live knowledge keys (ghost/telemetry never inflate; ratio <= 1); no-loss summary and failure headline report knowledge_rate and name the rate that failed | fixed in tree (spec-37) / verify live | integration_graph_coverage 1 test; no_loss_gate 8 tests | `specs/37-coverage-ratio-and-no-loss-summary-truthful.md` |
| **DEF-054b** | Reclaim space in a bloated redb: `compact()` grows the file here; rebuild path (copy live items+vectors into a fresh redb, verify counts, swap under the service) is the real reclamation; needed before running anything on the 4.1 GB store | open | rebuild test shrinks a bloated store and keeps every item readable | docs/ops/OBSERVABILITY.md |
| **DEF-054** | health `store.redb_bytes` + `redb_bytes_per_item`, backup manifest `redb_bytes`, `POST /v1/store/compact` + `amem job compact` (measured outcome; redb 2.6.3 compact grows the closed file 4.7→8.9 MB here — no shrink claim, do not run on prod) | fixed in tree (spec-38) | integration_store_compact 2 tests; health redb_bytes live | `specs/38-store-size-observable-compactable-and-bounded.md` |

### 2026-12-18 (Opus production-readiness review after specs 35-38 — verdict: NOT production ready)

Report: `docs/ops/OPUS-REVIEW-production-readiness-2026-12-18.md` (session 3ab4c602, 53 turns, $4.00;
full text in amem `amem/review/prodready-2026-12-18/{manifest,part-001..003}`). A1 predictions for the
2026-12-19 night are recorded here: consolidate P~0.7 HTTP 000 again; backup PASS ~4.3 GB (~38 GB free);
no-loss-gate REGRESSION with global rate ~0.89-0.95 (knowledge_rate is the informative number);
consolidate-health ERROR cascade unless the pass completes; metrics-append PASS frozen. A1 applied
2026-12-18: `TimeoutStartSec=1900` on `amem-consolidate.service` (backup `.bak-20261218T1235Z`,
daemon-reload done), so the job always gets to write its own failure line before systemd kills it.

| id | title | state | verify | doc |
|---|---|---|---|---|
| **DEF-055** (B1) | Consolidation never finishes: Steps 1-1b run synchronous O(n^2) pair lanes over topic `workspace` (39,966 live items, 38,913 telemetry => ~799M pairs per lane) with no await until Step 2; telemetry guard only stops telemetry being the loser, not being compared; ambiguous cosine pairs go to the LLM unfiltered; 49 consecutive nights red (last ok 2026-10-30). Fix (spec-39): pair lanes + conflict scan skip `workspace/activity/*`, log `elapsed_s` per step, log abandoned/error, cancellation token between topics. FIRST STEP: time a no-LLM pass on a copy of the 12-18 backup | open, spec-39 to write | copy pass < 600 s after fix; 3 nights exit 0 and elapsed_s <= 900 | report 2.1/3.3 A2 |
| **DEF-056** (B2) | No-loss gate probes via `retrieve_semantic(None,..)` (telemetry now excluded) while the global population keeps 38.9k telemetry rows => global rate ~0.89-0.95 by construction on 12-19. Fix (spec-40): probe knowledge on the default path and telemetry with `include_telemetry=true`; threshold 0.17 and populations unchanged; near-miss controls | open, spec-40 to write | each population probed on the path that serves it; both rates <= 0.17 | report 1.8/3.3 A3 |
| **DEF-057** (B3) | A red check never reaches a human: 49 red mornings, no alert; `/v1/health` says ok while maintenance is broken 7 weeks. Fix: systemd `OnFailure=` hook + `maintenance` block in health (`degraded` when last ok consolidation > 36 h), falsified with a planted failure | open | planted failure turns health degraded and notifies | report Part 1 B3, 3.3 A4 |
| **DEF-058** (B4) | Backups: sparse-aware copy (`FileCopier::StdSparseCopier`), free-space guard `max(3x allocated, 10% of volume)` (`SpaceProbe`/statvfs, `Deps` injected in tests), per-table `digest.<table>=rows:sha256` computed on the copy and compared on `--verify` (`TableDigester`), no-loss scratch copy uses the same. Verified live 2026-12-18 (deploy bd6129b): guard refused (free 31.2 GB < required 67.3 GB on /podman) exit 2 no generation; `--verify-only` legacy generation restored/served with 0 digests compared. OPEN: consistent snapshot — live `--verify` failed `restored live_items=43127 but manifest says 43131` (hot copy while the service writes; fix = in-process export under a read transaction, spec-42); off-device copy | fixed live; backup blocked on disk | backup unit 3 tests, integration_table_digest, live backup + verify | spec-41, report 2.2, 3.3 N3 |
| **DEF-054b** | Reclaim space in bloated redb. NEW evidence: growth is allocator doubling (539,504,640 B in all six 12-12..12-17 generations -> 4,295,503,872 B on 12-18); live file sparse (2.3 GB allocated vs 4.29 GB apparent); likely cause is the 12-18 code-graph indexing (entities 159,548, relations 483,700, pi-improved 3,644 files — HANDOFF 13,347/27,554 stale). Next: `redb_table_stats` example on copies of the 12-17 and 12-18 backups (no live access); then rebuild (`amem store rebuild`, per-table copy, gate: same tables/counts/sha256(k||v), post-swap live_items/graph stats/code files/canary) only if free pages dominate; operator decides on pruning pi-improved code graph if live bytes dominate | measured 2026-12-18 on backup copies (`docs/ops/DEF-054b-TABLE-STATS-2026-12-18.md`): stored bytes 208 MB -> 1,145 MB, of which code-graph tables (code_files/entity/relation/entity_by_item/relation_by_entity) are 964 MB = 84.2 %; file 4.29 GB apparent, 2.10 GB allocated; rebuild projection 1.3-1.8 GB; dropping pi-improved from the code graph would bring it near ~0.5-0.6 GB (operator decision) | measured; await operator decision + rebuild spec | stats on copies; rebuild gate if justified | `docs/ops/DEF-054b-TABLE-STATS-2026-12-18.md`, report 2.2/3.3 A6 |
| **DEF-059** (B6) | Outcome of an abandoned/errored pass invisible (no done/abandoned log; ApiError untraced); shutdown waits a running pass until SIGKILL (12-17) | open | log dropped/error line; cancellation token | report B6 |
| **DEF-060** | `metrics-append` passes daily writing the frozen Oct-30 baseline (`health_llm_calls=423`, `sum_*=null`); baseline age not recorded | open | record baseline age; values advance | report Part 1 point 3 |
| **DEF-061** | Spec-35 residual defects: `llm_deadline_hit=true` not parsed by consolidate-health (u64-only; test feeds `=1` which live job never writes); budget skip counted also as merge_synthesis_failed/declined; deadline not re-checked inside validation spawn (150 queued on 4 slots, worst ~9000 s); systemd TimeoutStartSec=1800 races the job POST timeout | open | parser driven by real summary_fields output; skip not counted as failure; deadline checked per permit | report 1.2-1.4, 1.6 |
| **DEF-062** | Spec-38 residual: health `redb_bytes` is apparent size (sparse file 2.3 GB allocated); `compact_file` uses `.expect()` (panic path), holds write lock for minutes on a 4 GiB file, comment says 4.7->6.4 while spec/test say 8.9; compact route should be behind a config flag default off; test items `workspace/probe/*` appearing in 2 of 5 injections | open | flag-gated route, no panic, comment/test aligned | report 1.12-1.13 |
| **OPS-036** | DONE live 2026-12-18T17:29Z (spec-47, deploy 14e5f6e): backup ok 540.5M items=43513; verify ok restored+served live_items=43513==manifest, digests 16/16, 17 s; manifest snapshot=service-export; export root = backups dir (symlink policy caught the wrong root on first try). Spec-47 (DEF-058 consistent backup): `rebuild_export::export_snapshot` copies every table under ONE read transaction; `RedbStore::export_snapshot` / `MemoryService::export_snapshot`; `POST /v1/store/export` with `AMEM_EXPORT_DIR` policy (`export_dst_allowed`); backup job takes the generation's redb from `HttpSnapshotSource` (Deps.snapshot, refuses on failure), manifest `live_items` = snapshot's own items rows, `snapshot=service-export`. Tests: integration_store_export 1 (post-export writes absent), routes::store policy 1, job::backup 9. Live `backup --verify` pending deploy + AMEM_EXPORT_DIR drop-in | in tree (spec-47) | gate; then live backup --verify | spec-47 |
| **OPS-040** | Production-gaps document authored: `docs/ops/PRODUCTION-GAPS-2026-12-18.md` — open items: clean night (then 3), rebuild cutover (window = operator), off-device copy + retention (operator), code.redb verification limits (rebuild live, real restore drill, health code_store block, two-transaction mentions note), A7 (compact guard, DEF-048, DEF-064/065), operator decisions; includes certificate checklist | open | first 05:00 run 2026-12-19; operator window | docs/ops/PRODUCTION-GAPS-2026-12-18.md |
| **OPS-039** | DONE live 18:20Z (spec-50, deploy 8a42aaf): health degraded with maintenance.ok=false naming consolidate+consolidate_health; ALERTS.log appended; OnFailure on 3 units verified; backup unit now sets AMEM_BACKUP_LOG so the nightly logs (manual verify logged stdout only — health honestly flags backup stale); Spec-50 (B3): `/v1/health` `maintenance` block (reads each job's state log: ok/stale/age/issues; `status: degraded` when a job is red; absent state dir stays ok) + `deploy/systemd/user/amem-alert.service` + `OnFailure=` on 5 job units; tests 7; live verify after deploy: health shows consolidate/consolidate_health issues as degraded; ALERTS.log line; OnFailure property | in tree (spec-50) | gate; deploy + unit install + live checks | spec-50 |
| **OPS-038** | DONE live 2026-12-18T18:00Z (spec-49, deploy f562986): no-loss gate PASSED — rate=0.004420 knowledge_rate=0.046561 threshold=0.17 total=41399 knowledge_total=1890 knowledge_unreachable=88 (was 0.224868 / 425); DEF-066 CLOSED with threshold/k/population unchanged; search latency 40-55 ms. Spec-49 (DEF-066 part 3): `search::query_term_evidence(query,item)` + `effective_decay = decay.max(evidence)` — exact query-term identity (key/tags/content) pins the fused score against the recency prior; unit tests 28 pass in search::tests; evidence = key/tags only (content excluded — keeps spec-06 used>5x-unused test passing, 7 passed); effective_decay=decay.max(evidence); integration test fails pre-fix (verified) and passes after; live no-loss gate pending deploy | in tree (spec-49) | gate; live gate knowledge_rate <= 0.17 | spec-49 |
| **OPS-037** | DONE live 17:35Z (spec-48): over-fetch window widened but knowledge_rate 0.216 -> 0.225 (no effect; candidates were already fetched; live `_all` probe shows unreachable items at global ranks 16/18; recency decay is the cause -> spec-49). Spec-48 (DEF-066 part 2): default retrieval candidate window when telemetry excluded raised from max(k*10,50) to max(k*50,500) because exclusion happens after fusion and telemetry is ~90-95% of the store; test with 150 telemetry rows vs 1 knowledge item (fails pre-fix); live no-loss gate re-measure pending | in tree (spec-48) | gate; live gate knowledge_rate <= 0.17 | spec-48 |
| **OPS-035** | DONE live 2026-12-18T16:29Z (spec-45, deploy b59a147): `amem job code-refresh --path <repo>` + `code.repos` registry + hooks in 4 repos (host+container both verified rc=0 ~170ms) + `amem-code-refresh.timer` 2-min (first run: amem 1080ms, orki-ng 143ms, laya-rs 54ms, pi-improved 175ms remote-digest-hit). Spec-45 (DEF-067 part A, dynamic graph): `amem job code-refresh [--path <dir>]… [--repo <name>]` incremental remote refresh; `code.repos` registry in amem.json (+ `config show` row); per-repo git hooks (post-commit/post-merge/post-checkout, fail-open, flock, container+host binary lookup) via `scripts/install-code-hooks.sh`; host timer `amem-code-refresh.timer` every 2 min; token from arg/env/config/`~/.hermes/amem-bearer`; per-repo log line. `amem job` dispatch moved to job/dispatch.rs. Tests: code_refresh 4, config 20, show row 11 | in tree (spec-45) | gate; then install timer+hooks+config on host and run `--path` live | spec-45 |
| **OPS-034** | Spec-42 rebuild engine landed: `amem store rebuild --src <file> --dst <new>` (traits `StoreRefactoring`/`IntegrityGate`, real `RedbRebuilder`/`PerTableDigestGate`), enumerates tables via redb listing (unknown table = hard error before dst created), batch 10k rows/txn, refuses locked source and existing dst, never swaps. Tests: integration_store_rebuild 4 (copy+gate, unknown table, locked source, tampered dst). Live run on the 4.3 GB store waits for operator stop window | in tree (spec-42) | gate; then operator cutover | spec-42 |
| **DEF-067** | Two-database option (operator 2026-12-18): split code-graph tables (`code_files`, code entities/relations) into a `code.redb` opened alongside the main store; keeps the 4 GiB store small and makes code re-index independent. Part A DONE (spec-45, b59a147): the graph is refreshed per commit (hooks) and every 2 min (timer), with `--path`; part B (separate code.redb, spec-46) pending | open part B (spec-46) | design + spec + tests | operator message 2026-12-18 |
| **DEF-066** (B2 follow-up) | ROOT CAUSE 2026-12-18: no-loss knowledge population counted the 2,157 `amem-hold/*` review-inbox rows (no vector/fulltext/graph by spec-02 R5) as knowledge probes — 2,157 of 2,389 unreachable; same bug understated graph_coverage (1,120/4,047 -> true 1,120/1,890). Fix spec-46 in tree: `is_knowledge_key`/`is_hold_key` predicates, inbox excluded from probe population + coverage, controls for lookalikes; threshold unchanged. History: Live no-loss gate on the 12-18 store after spec-40 (deploy d3c9f2d, 2026-12-18T15:02Z): global `unreachable_rate=0.060907` (probe path fix works — telemetry reachable via include_telemetry=true) but `knowledge_rate=0.590752` (2389 of 4044 knowledge probes unreachable) → REGRESSION per unchanged threshold 0.17. Real knowledge retrieval defect and/or probe race (the gate opens a fresh AgentMemory whose HNSW index rebuilds in background; probes may run before the vector lane is ready). Must NOT loosen the threshold; investigate: wait for index-ready before probing, then re-measure; if still >0.17 it is a retrieval defect | open | gate on a quiescent copy after index-ready; knowledge_rate <= 0.17 | spec-40, no-loss log 2026-12-18T15:02:42Z |
| **DEF-065** | Gate #156 flake: `integration_persistence part1::test_search_survives_restart` failed under the gate's parallel load ("the TOP score ... moved more than 5% across restart (0.03105 -> 0.02938) — the vector lane did not survive") while passing 3/3 standalone. Family of DEF-030/DEF-036 (flakes, root cause open) | open (flake) | 50-loop repro under load; serialise without touching assertions | gate #156 log |
| **DEF-064** | Gate #153 flake: `http_smoke part2::test_related_route_answers_with_graph_expanded_results` failed under the gate's parallel load ("search never saw rel-1 (store/commit path broken)", 15.9 s) while passing 4/4 standalone (1.17 s). Same family as DEF-030/DEF-036 (gate-load flakes); root cause open | open (flake) | 50-loop repro under load; serialise tests without touching assertions | gate #153 log |
| **DEF-063** | Indexer scope (spec-43, DONE + verified live 2026-12-18, deploy ee3d86d): `walk_rust` skips only SKIP_DIRS and ignores `.gitignore`; pi-improved's 3,644 stored files are ALL `_repos/` third-party clones (0 under `crates/`); walk sees 6,200 `.rs` (5,324 `_repos`, 822 `crates`, 37 `xtask`, 54 scratch/benchmarks); the 3,644 was a truncated index (300 s client timeout during index on 2026-12-18). Fix: respect `.gitignore` (+ `ignore` crate), add `--exclude` flag, near-miss tests; then purge+reindex pi-improved own code | open spec-43 | `/v1/code/pi-improved/files` has crates/ and no _repos/; code_impact non-empty | report 2.4/N5 |
| **OPS-031** | Opus production-readiness report filed (docs/ops) and stored in amem (4 items, read-back verified); INDEX updated | done | report reachable by search | docs/ops/OPUS-REVIEW-production-readiness-2026-12-18.md |

### 2026-12-18 (disk cleanup + deploy tracking, operator: "corra a skill de limpeza" / "esse tipo de rastreamento tem de ser feito!")

| id | title | state | verify | doc |
|---|---|---|---|---|
| **OPS-032** | Disk cleanup 2026-12-18 (disk-janitor + project-scratch-cleanup): shared target `/projects/_cache/targets/debug` pruned of stale binary variants keeping the newest per name — 9,416 files / **187 GB** freed (list: `/projects/_tmp/amem-prodready-review-20261218/stale-target.txt`); `~/.local/bin` on lnx tidied — 116 old archives (67 `amem.bak-*`, rollbacks, retired scripts, old pii copies) = 5.79 GB moved to `/var/tmp/lnx-local-bin-retired-20261218/` with `MANIFEST.tsv` (name, size, sha256, mtime, origin); `_trash` entries older than 15 days emptied via `safe-remove.sh --apply` (525 entries, 12 MB -> 5.7 MB, manifest under `_trash/safe-remove-<ts>/`). `/podman`: 96 % (27 GB free) -> **67 % (201 GB free)** | done | df /projects; MANIFEST.tsv | this row |
| **OPS-033** | Deploy tracking + backup retention (spec-44): `scripts/deploy-retention.py` appends each deploy to `~/.local/share/amem/deploy-history.tsv` (ts, sha256, size, backup), keeps newest `DEPLOY_KEEP_BAKS` (=3) `amem.bak-*` beside the binary, moves older ones to `~/.local/share/amem/retired-bin/` with `MANIFEST.tsv`; called from `scripts/deploy-amem.sh` after a successful deploy (retention failure = warning, deploy still succeeds); `--self-test` fixture | fixed in tree (spec-44) | self-test ok; bash -n; gate | spec-44 |
