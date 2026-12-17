# The Hermes hook that injects graph context (2026-09-27, rebalanced 2026-09-28)

> **Correction (2026-12-17, Opus context-quality review):** the `+0.44 vs +0.50` figure in this document was
> superseded by an order-balanced re-run: graph-context +0.375 (n=36, p≈0.06), and the injected lane-h1
> block measured +0.075 (4W/6L/30T). The graph cap is 900 chars (not 1 600; the comment was stale), the hook
> latency measured 1.3-1.9 s (not 80-190 ms), and the second `/graph-context` call was removed (the lane
> returns `relations`). See `OPUS-REVIEW-context-quality-paper-2026-12-17.md`; the hook itself is authoritative.


> **Status: reference (dated record).** Kept for provenance; it describes the state at its own date, not the current system — see `docs/INDEX.md` for the catalogue and `HANDOFF.md` for current state.

**One sentence:** every model call in Hermes now receives a block of typed entity-graph context for
the current task, injected by `~/.hermes/hooks/agent-memory-pre.sh` — the same hook that injects the
matching memory items — and it is one environment variable away from being switched off.

**2026-09-28 update (spec-15):** the block used to be 3 item **headlines** (140 chars each, usually
cut before the finding) plus up to 1600 chars of graph — so the graph, the lane whose own judged gate
failed (+0.44 vs a +0.50 bar), was routinely ~70% of what the model saw. The hook now renders up to
**600 chars per item** (word-boundary truncated, `…` when cut, date + kind tag carried on the line)
and caps the graph block to **≤25% of `MAX_CTX`** (default 600 chars). Retrieval, ranking and the
`k=3`/`k=6` request parameters are unchanged — this is a rendering fix, not a ranking change. The hook
also now skips housekeeping turns entirely (Hermes' own background memory/skill-review prompts,
liveness probes) — no search, no graph call, no injected block — so those calls stop spending tokens
and stub requests on turns that have no task content to search for.

## Where it sits

```
Hermes session
  └─ hook: pre_llm_call  →  ~/.hermes/hooks/agent-memory-pre.sh
        ├─ housekeeping user message? ──► emit nothing, no HTTP calls at all (spec-15 R3)
        └─ else:
              ├─ GET /v1/memory/workspace/search?q=<sanitized query>&k=3        ← items, up to 600 chars each + date/kind (spec-15 R1/R4)
              └─ GET /v1/memory/workspace/graph-context?q=<same query>&k=6      ← typed context (spec-12 route), capped to ≤MAX_CTX/4 (spec-15 R2)
     stdout: {"context": "<items block>\n\n<graph block>"}                      → injected into the prompt
```

The hook lives in `~/.hermes/hooks/`, **outside the hermes-agent source tree**, so it survives
upgrades (that was true before this change and remains true). It is declared in
`~/.hermes/config.yaml` under `hooks: pre_llm_call:` and recorded in
`~/.hermes/shell-hooks-allowlist.json`.

## What the injected block looks like (2026-09-28)

Items now carry content, not a truncated opening line, plus the item's date and kind tag when the
service returns that metadata:

```
[agent-memory insights (from http://192.0.2.10:7420)]
  - amem/findings/graph-lane-masked-protocol-was-98pct-seed-rule-2026-09-25 [2026-09-25 type:finding]: The concept-graph retrieval lane scored 9.10% on the masked-seed protocol, but 98.1% of those hits had the ANCHOR (the item own concept the seed was chosen to be adjacent to) present in the expansion. Removing the anchor (the DECISIVE ARM) collapses recovery to 2.19%, versus a frequency-matched NULL of 0.93% - a 1.26 point margin on 26 of 1187 items. […up to 600 chars, word-boundary truncated…]
```

The graph block is unchanged in shape, only smaller (capped to ≤25% of `MAX_CTX`, default 600 chars
instead of 1600):

```
[entity-graph context (from http://192.0.2.10:7420) — TYPED CONTEXT, NOT RANKING. The judge measured this lane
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

## Housekeeping turns are skipped entirely (spec-15 R3)

Hermes fires `pre_llm_call` on its own housekeeping turns too — background memory/skill review,
liveness probes — turns with no task content to search for. The hook now matches the **whole** user
message (case-insensitive, exact equality — never a prefix/substring match) against a small allowlist
and, on a match, exits before making any HTTP call at all: no search, no graph call, no injected
context.

Allowlist: `review the conversation above`, `update the skill library`, `say only ok`, `pong`,
`ledger-check`, `indicator-test*` (glob), and any message that is empty or ≤2 tokens. **Equality, not
prefix-matching, is load-bearing here**: a real user request that happens to start with the same words
as Hermes' own background-review prompt ("review the conversation above and tell me what I missed")
must still be injected — a looser matcher that also swallows real turns is the dangerous failure mode,
not "nothing gets injected." See `specs/checks/15-hook-injection-shape.sh` cases `housekeeping` and
`near-miss` for the executable version of this rule.

## Cost, measured

The previous "~0.09 s per model call" figure here undercounted badly: the real access log
(`~/.hermes/state/amem-access.log`) has recorded runs up to **1023–1513 ms**, dominated by network
retries against the deployed service, not by hook-side rendering — the item/graph text assembly itself
is negligible (bash + `jq`, no extra process). Rendering more content per item did not change this
picture: three real post-spec-15 calls against the live service measured **166 ms, 169 ms, 176 ms** —
statistically the same as a same-day pre-change call at **168 ms** for the identical query. The 10×-slower
outliers pre-date and post-date this change equally; they come from the progressive-fallback retry loop
(up to 3 attempts, 1 s sleep between), not from what gets rendered.

| | value |
|---|---|
| injected chars (real query, `entity graph lane`, both lanes present) | before: **2168** (items ~140 chars each + ~1600-char graph); after: **2748**, split `item_chars=1774` / `graph_chars=600` — items are now the majority share |
| item cap | `ITEM_CHARS=600` per item, word-boundary truncated with `…` (was a hard 140-char cut) |
| graph cap | `GRAPH_CHARS=600` by default, runtime-clamped to `min(600, MAX_CTX/4)` so it can never exceed 25% of the block (was a flat 1600) |
| whole-block cap | `MAX_CTX=4000` (overridable via `AGENT_MEMORY_MAX_CTX`, used only by `specs/checks/15-hook-injection-shape.sh`) |
| failure mode | fail-open: any non-200, unparseable JSON, `"graph":"empty"` or empty entity list appends **nothing** and never injects an error message |

## Controls, each verified

| control | how to use it | verified by |
|---|---|---|
| **kill switch** | `AGENT_MEMORY_GRAPH_IN_CONTEXT=0` in the hook's environment | run with it set: graph block absent, items block intact (`/projects/_tmp/hook-verify.txt`) |
| **fail-open** | point `AGENT_MEMORY_URL` at a server whose route 404s | run against a flag-off server: no graph block, no error text, exit 0 (same file) |
| **server-side off** | remove the `Environment=AGENT_MEMORY_ENTITY_GRAPH=true` line from the unit and restart | route returns 404 naming the flag; the hook then injects nothing extra |
| **revert the hook itself** | `cp ~/.hermes/hooks/agent-memory-pre.sh.bak-<ts> ~/.hermes/hooks/agent-memory-pre.sh` (latest as of spec-15: `agent-memory-pre.sh.bak-20260928T033940Z`, the pre-rebalance script) | the backup is the pre-change script, byte-identical to what ran before |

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
