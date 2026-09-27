# The Hermes hook that injects graph context (2026-09-27)

**One sentence:** every model call in Hermes now receives a block of typed entity-graph context for
the current task, injected by `~/.hermes/hooks/agent-memory-pre.sh` — the same hook that injects the
matching memory items — and it is one environment variable away from being switched off.

## Where it sits

```
Hermes session
  └─ hook: pre_llm_call  →  ~/.hermes/hooks/agent-memory-pre.sh
        ├─ GET /v1/memory/workspace/search?q=<sanitized query>&k=3        ← items (unchanged, since 2026-09-19)
        └─ GET /v1/memory/workspace/graph-context?q=<same query>&k=6      ← NEW: typed context (spec-12 route)
     stdout: {"context": "<items block>\n\n<graph block>"}                → injected into the prompt
```

The hook lives in `~/.hermes/hooks/`, **outside the hermes-agent source tree**, so it survives
upgrades (that was true before this change and remains true). It is declared in
`~/.hermes/config.yaml` under `hooks: pre_llm_call:` and recorded in
`~/.hermes/shell-hooks-allowlist.json`.

## What the injected graph block looks like

```
[entity-graph context (from http://10.10.10.217:7420) — TYPED CONTEXT, NOT RANKING. The judge measured this lane
at +0.44 on a 0-10 scale against a +0.50 bar, so treat it as a pointer to what the corpus says about
these entities, never as a replacement for the items above. Disable: AGENT_MEMORY_GRAPH_IN_CONTEXT=0]
  - [CONCEPT] Concept Graph — A graph structure derived from items that underwent technical changes…
  - [CONCEPT] Quality Gate — …
  - relation: A -> B  (…)
```

**The verdict travels with the context on purpose.** The judged answer-quality gate for this lane
FAILED (+0.44 against a bar of +0.50 registered before the run — register C112, and
`docs/ops/DEPLOY-ENTITY-GRAPH-LANE-2026-09-27.md`). Injecting it into every call is a **product
decision taken with that number known**, not a measured improvement, and any model reading the block
is told exactly that, so it never treats the graph as a better source than the items above it.

## Cost, measured

| | value |
|---|---|
| injected chars (real query) | **2179** total: items block + ~1460 of graph context (6 entities) |
| added by the graph call | ~0.09 s per model call (0.057 s → 0.151 s measured) |
| cap | 1600 chars for the graph block, 4000 for the whole context |
| failure mode | fail-open: any non-200, unparseable JSON, `"graph":"empty"` or empty entity list appends **nothing** and never injects an error message |

## Controls, each verified

| control | how to use it | verified by |
|---|---|---|
| **kill switch** | `AGENT_MEMORY_GRAPH_IN_CONTEXT=0` in the hook's environment | run with it set: graph block absent, items block intact (`/projects/_tmp/hook-verify.txt`) |
| **fail-open** | point `AGENT_MEMORY_URL` at a server whose route 404s | run against a flag-off server: no graph block, no error text, exit 0 (same file) |
| **server-side off** | remove the `Environment=AGENT_MEMORY_ENTITY_GRAPH=true` line from the unit and restart | route returns 404 naming the flag; the hook then injects nothing extra |
| **revert the hook itself** | `cp ~/.hermes/hooks/agent-memory-pre.sh.bak-20260927T202451Z ~/.hermes/hooks/agent-memory-pre.sh` | the backup is the pre-change script, byte-identical to what ran before |

## Allowlist note, and the trap that cost an hour of diagnosis

Changing the script makes its recorded `script_mtime_at_approval` stale, and **`hermes hooks doctor`
is not the runtime**: the doctor reported the hook as fine while the *already-running* session had
silently stopped firing it. Measured sequence (2026-09-27):

| time | what happened |
|---|---|
| 20:24 | hook installed with the graph block; doctor flagged mtime drift (a warning, I assumed) |
| 20:26 | allowlist record refreshed; doctor reported `✓ allowlisted · ✓ unchanged since approval` |
| 20:26–20:28 | **my own long-running session fired the hook ZERO times** — the `[agent-memory insights …]` blocks stopped appearing in tool results, and the ledger had no line from it |
| 20:28 | a FRESH session (`hermes chat -q …`, session `20260927_202810_e00a87`) fired it once: `chars=2589 graph=yes` |

**The rule this establishes:** an edited hook is **silently skipped while its approval record is stale** — the runtime gates on the recorded mtime, and `doctor` keeps saying the hook is allowlisted. Refreshing the record *does* restore firing, **in the same session**: a correction to a first pass that concluded a restart was required (it read the drop in blocks during the stale window as a permanent per-process state, and the ledger's task-less lines as unrelated). The same long-lived session that received nothing during the window has since carried the graph block again, with its `[entity-graph context …]` section and the verdict header visibly present in its own context — so no restart was needed, and none was performed.

So when a hook change has to be verifiable: do not trust the doctor alone, do not trust "it worked before", and do not conclude "never fires" from an absence of output — establish *which* it is with the ledger, and use a **new** session to get a clean, task-tagged first firing.

That is why the hook now writes two best-effort logs, both bounded and both silent on failure:

```
~/.hermes/state/hook-invocations.log     one line per INVOCATION, written before any early exit
~/.hermes/state/amem-hook-firings.log    one line per REACHED-THE-END firing:
                                         timestamp, injected chars, graph=yes/no, task id
```

The second one is how "the graph block is really in the prompt" was settled with a number rather than
an inspection: `2026-09-27T20:28:33Z  chars=2589  graph=yes  task=20260927_202810_e00a87`.

If you prefer the CLI approval path, `hermes hooks revoke <command>` followed by an approval (TTY
prompt, or `hermes chat --accept-hooks`) does the same thing.

## Why the graph is loadable only in a maintenance window

Unrelated to the hook, but part of the same feature: materialising the graph in the live store
requires the service **stopped**, because redb is single-writer and the load is a write. Measured
error with the service up: `FATAL: cannot open store … Database already open. Cannot acquire lock.`
See §6 of `docs/ops/DEPLOY-ENTITY-GRAPH-LANE-2026-09-27.md` for the full procedure.
