# Deploying the opt-in entity-graph lane (2026-09-27)

> **Status: reference (dated record).** Kept for provenance; it describes the state at its own date, not the current system — see `docs/INDEX.md` for the catalogue and `HANDOFF.md` for current state.

**One sentence:** production now runs a binary that *contains* the entity-graph lane built in
spec-12/spec-13 — with the lane **disabled** — and the deploy was verified through the service, on a
production snapshot, and by the repo's own knowledge-preservation gate.

**Why disabled, stated first:** the judged answer-quality gate (G5) **failed** — adding the graph's
context improved answers by **+0.44** on a 0–10 scale against a bar of **+0.50** registered before
the run (register C112). The measured conclusion was *do not wire this lane into the query path*, and
this deploy does not wire it in. What ships is capability, not behaviour.

---

## 1. What changed, and what deliberately did not

| | before | after |
|---|---|---|
| build serving | `0.1.0+9e4dc05` (2026-09-25) | **`0.1.0+deb7dd4`** (2026-09-27T19:27:57Z) |
| binary | 47,146,792 B | 47,389,840 B (**+243,048 B, +0.5%**) |
| features | default | `--features entity-graph,llm` |
| entity-graph route | absent from the binary | present, **disabled** (flag defaults false) |
| `AGENT_MEMORY_ENTITY_GRAPH` in the unit | absent | **still absent** (verified on the host) |
| retrieval path, item count, data | — | **unchanged** (1203 items before and after) |

The lane is reachable only by explicitly setting `AGENT_MEMORY_ENTITY_GRAPH=true` (or
`--entity-graph true`); with the flag off the route answers `404` and names the flag:

```
{"error":"the entity-graph route is disabled; set AGENT_MEMORY_ENTITY_GRAPH=true (or --entity-graph true) to enable it"}
```

## 2. Why deploy a lane that measured negative

Because the artifact is **committed, reviewed and measured**, and shipping it disabled keeps the
production binary reproducible from the tree while making enablement a one-line change if a future
measurement ever justifies it. Deleting the work would discard the only measured answer this idea
has produced. The alternative was also analysed and rejected: a build *without* the feature would
have shipped a byte-different binary whose only difference is subtracted code, with no way to test
the lane against production data later without another deploy.

## 3. What was verified, and by what

**Pre-deploy baseline** (`/projects/_tmp/deploy-baseline-20260927T191349Z.txt`): service
`0.1.0+9e4dc05`, `live_items 1203`, unit active with `NRestarts=0`, 17 rollback binaries on disk.
A backup was taken **and its manifest verified** before anything was touched:
`amem-weekly-20260927T191351Z (11M, items=1203, build=0.1.0+9e4dc05)`.

**Deploy** (`/projects/_tmp/deploy-entitygraph-20260927T192756Z.txt`), in the repo's own order
(build → upload → sha compare → swap with a rollback copy → restart → **verify through the service**):

```
sha matches (f734b38918cacaca)            # local binary == uploaded binary
rollback copy: amem.rollback-deb7dd4-20260927T192832Z
serving : 0.1.0+deb7dd4   git_dirty: False   live_items: 1203 (expected 1203)
VERDICT : PASS — expected build serving, counts unchanged
```

**Deep artifact tests** (`/projects/_tmp/lane-deep-test.txt`, `/projects/_tmp/prod-scale-lane-test.txt`,
`/projects/_tmp/startup-measure.txt`):

| test | result |
|---|---|
| feature build + flag **off** | health 200; graph route **404 naming the flag**; search 200 |
| feature build + flag **on** (copy, spare port) | **200 with typed entities** (name/type/description) + relations |
| **default** build + flag on | route 404 **and** `entity-graph` subcommand `unrecognized` → the surface is *compiled out*, not merely disabled |
| startup | sub-second to the first healthy response, with the answering PID verified to be the started PID |
| RSS | 213 MB (no feature) vs 212–215 MB (feature) → no measurable difference |
| **data safety** | on a production snapshot: `entity-graph load` → `items_total` **unchanged (1203 = 1203)**; the loader writes the graph tables only |
| lane at production scale | snapshot of the live store (1203 items) + existing cache → coverage **1184/1203 (98.4%)**; flag-on queries returned 12 entities each |

**Live service after the deploy** (`/projects/_tmp/live-surface-test-20260927T193356Z.txt`): `NRestarts=0`,
RSS 212 MB, **zero warnings or errors in the journal since the restart**, search/catalog/tag all 200
with 10 results per query, MCP handshake OK with **7 tools** on the single listener, the disabled
route 404, and the installed binary's sha equal to the built one (18 rollback copies retained).

**Knowledge-preservation gate** (`/projects/_tmp/noloss-postdeploy-20260927T193342Z.txt`) — the
repo's own reachability gate, re-run after the deploy on a copy of the live store:

```
ok: unreachable_rate=0.161264 <= threshold=0.17
    (total=1203 hit=960 sibling=49 unreachable=194 skipped=0)
no-loss gate PASSED
```

Its installed copy on the host was checksummed against the repo's before use: **no drift**.
Service healthy afterwards (`0.1.0+deb7dd4`, 1203 items).

## 4. What is NOT proven

* **The lane's behaviour on the live service is unproven by construction** — it is disabled there.
  Every flag-on observation comes from copies: a fixture of the live store (1203 items) and the eval
  copy (1187 items).
* **Search output was not captured as a before/after set comparison.** The regression signals that
  *were* captured: identical item count, the ranking entry points unmodified (spec-12's behavioural
  criterion), the in-process ranking-identity test, and the reachability gate above. A future deploy
  should snapshot a few query results pre-swap; that gap is noted rather than papered over.
* The G5 verdict and the three zero-entity items are properties of the measured corpus, not of this
  deploy.

## 5. Risks, and the answers to them

| risk | mitigation / measurement |
|---|---|
| data loss on restart | verified backup before the swap; item count identical after; store read-back verified |
| wrong binary installed (the C65 trap) | `--bin amem` build + sha256 compare + verification **through `/v1/health`**, never through the uploaded file |
| startup exceeding the unit's `TimeoutStartSec=90` | measured sub-second; the ONNX model loads lazily, and the 90 s budget is untouched |
| memory growth | 212 MB after, vs 213 MB for the previous binary — no measurable difference |
| the lane accidentally enabled | unit has no `AGENT_MEMORY_ENTITY_GRAPH` line (checked on the host); the route 404s live |
| rollback | `amem.rollback-deb7dd4-20260927T192832Z` (+18 older); command in the evidence file |
| pre-existing dead code surfacing in the new feature build | `fnv1a_hex` (`consolidate.rs:35`) warns as unused in the `fastembed-onnx` build — pre-existing, warning only, not deploy-blocking |

## 6. Enabling it later (only with a new pre-registered measurement)

1. `Environment=AGENT_MEMORY_ENTITY_GRAPH=true` in `~/.local/share/systemd/user/amem.service`
2. `systemctl --user daemon-reload && systemctl --user restart amem.service`
3. Materialise the graph in the live store — **IN A MAINTENANCE WINDOW, with the service STOPPED.**

   **WHY THE STOP IS NOT OPTIONAL (measured 2026-09-27, `/projects/_tmp/single-writer-proof.txt`):**
   the store is redb, which is **single-writer** and takes an exclusive lock for writing, and the load
   is a WRITE (it materialises the graph tables). With the service running it fails immediately:

   ```
   $ amem entity-graph load --data-dir … <cache>
   FATAL: cannot open store at "…": storage (redb) database error:
          Database already open. Cannot acquire lock.            (exit=2, nothing written)
   ```

   The same command against the same store with nobody holding it: `written_entities 8627`,
   `verified true`, `exit=0`. The loader builds the whole graph in memory before it opens the store,
   so the failure is safe but useless — it will simply never work while the service is up. There is no
   REST/MCP route that materialises the graph (the load is a CLI subcommand of the shipped binary by
   design, C85), so the operator path is the CLI and the CLI needs the lock.

   ```bash
   curl -s http://127.0.0.1:7420/v1/health   # record items BEFORE
   systemctl --user stop amem.service
   ~/.local/bin/amem entity-graph load --data-dir ~/.local/share/amem/data/rest <cache.jsonl>
   ~/.local/bin/amem entity-graph status --data-dir ~/.local/share/amem/data/rest
   systemctl --user start amem.service        # ALWAYS — put it in a trap if scripted
   curl -s http://127.0.0.1:7420/v1/health   # items AFTER must be >= BEFORE
   ```

   Take a **verified backup immediately before** (`~/.local/bin/amem-backup.sh`), and script the stop
   with a `trap` that restarts the service even if the load fails: a script exiting early must never
   be the reason amem is offline. Expect `items_with_entity` ≈ 98% of `items_total` (the residue is
   items the extractor found no entities in) and **`items_total` unchanged** — the loader writes only
   the graph tables, verified on a snapshot (1203 = 1203) and on live (1211 = 1211).

   **The lock is EXCLUSIVE, not merely "no second writer" — even a READ-ONLY CLI cannot open the live
   store** (measured 2026-09-27, same error, exit 2):

   ```
   $ ~/.local/bin/amem entity-graph status --data-dir ~/.local/share/amem/data/rest
   FATAL: cannot open store at "…/data/rest": storage (redb) database error:
          Database already open. Cannot acquire lock.        (exit=2)
   $ curl --get --data-urlencode "q=concept graph" http://127.0.0.1:7420/v1/memory/workspace/graph-context
   {"query":"concept graph","graph":"ok","entities":[…]}      (HTTP 200)
   ```

   So while the service runs, **the service IS the access path** (REST/MCP) and no CLI can inspect the
   store — which is also why the repo's own tooling (backup, no-loss gate, every test in this project)
   copies the store to a scratch dir first (`deploy/no-loss-gate.sh:26`).

   ### The consequence that matters more than the lock: the graph is a SNAPSHOT, not a live index

   New items written by the service after a load are **absent from the graph** and nothing refreshes
   it, because the entity graph has no in-service write path (unlike the concept graph, which indexes
   each item inside its own write transaction). Measured drift: **1211 items at load time → 1217
   fifteen minutes later**, coverage falling from 97.8% as the corpus grows. A context block served to
   every query therefore describes an increasingly stale graph. Fixes, cheapest first:

   1. a scheduled maintenance window (stop → load → start) inside the existing nightly backup cron;
   2. **the real fix**: an in-service maintenance path — the service already holds the lock, so a
      guarded handler can load/refresh the graph with no downtime — plus a freshness field in
      `/v1/health` (`items_with_entity` vs `items_total`) so the drift is visible instead of inferred.
      This is a new spec-sized change, not a tweak, and it is the prerequisite for treating this lane
      as production infrastructure rather than an experiment.
4. Verify: `GET /v1/memory/<topic>/graph-context?q=…` returns `"graph":"ok"` with entities.
5. **Prerequisite that is not a step:** a *new* gate — registered before its first run — for whatever
   change is being proposed, because the existing gate already failed at +0.44.

> **Applied once, 2026-09-27** (explicit user directive, verdict known): the flag is ON in production,
> the graph is materialised (coverage 1184/1211, 97.8%), and the injected context in every model call
> carries the verdict in its own header. Reversal is one line — see `docs/ops/HERMES-GRAPH-CONTEXT-HOOK.md`.

## 7. Evidence index

```
/projects/_tmp/deploy-baseline-20260927T191349Z.txt      pre-deploy state + verified backup
/projects/_tmp/deploy-entitygraph-20260927T192756Z.txt   the deploy, step by step
/projects/_tmp/lane-deep-test.txt                        build variants, flags, routes, RSS, data safety
/projects/_tmp/prod-scale-lane-test.txt                  the lane on a production snapshot (1203 items)
/projects/_tmp/startup-measure.txt                       startup, with the answering PID verified
/projects/_tmp/live-surface-test-20260927T193356Z.txt    every live read surface + journal
/projects/_tmp/noloss-postdeploy-20260927T193342Z.txt    the knowledge-preservation gate
```
