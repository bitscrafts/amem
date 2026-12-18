# Hooks — how agents search and insert into amem (Hermes integration)

The hooks are shell scripts (plus one Python MCP bridge) that live **outside** the repository in
`~/.hermes/hooks/` and are declared in `~/.hermes/config.yaml`. Versioned copies of the tracked
ones are in [`../../deploy/hermes/`](../../deploy/hermes/) and must stay byte-identical to the
live files (`deploy/hermes/README.md` has the sync procedure). This document describes what each
hook does, its contract, its failure mode and how to disable or debug it.

All hooks talk to the REST surface at `AGENT_MEMORY_URL` (default `http://<host>:7420`) and send
a bearer token when present: `AGENT_MEMORY_TOKEN`, else the 0600 file
`AGENT_MEMORY_TOKEN_FILE` (default `~/.hermes/amem-bearer`). That token is the **same** bearer
the service is configured with (`~/.config/amem/bearer.env`).

## 1. The hook set

| hook | event | timeout | fail mode | what it does |
|---|---|---|---|---|
| `agent-memory-gate.sh` | `pre_tool_call` | 90 s | **fail_closed** (blocks the tool call, exit 2) | the mandatory IN/OUT gate: before any tool runs for a task, amem must be **queried** (search) and must **accept** a start-of-task record. If amem is unreachable or refuses the write, the tool call is refused. The only Hermes event that can block is `pre_tool_call`, which is why the mandate lives here |
| `agent-memory-pre.sh` | `pre_llm_call` | 15 s | fail-open (empty stdout = nothing injected) | the **search** half of every turn: searches amem for the task terms and prints `{"context": "..."}`; also calls `/v1/memory/<topic>/graph-context` and appends typed entities/relations (3 s timeout, 1600 chars cap, fails open). The injected graph header states that the judged quality gate measured +0.44 against a +0.50 bar — a product decision with the number known, not a measured win. `AGENT_MEMORY_GRAPH_IN_CONTEXT=0` turns the graph block off |
| `agent-memory-ledger.sh` | `post_tool_call` | 10 s | fail-open, failure announced on stderr | the **insert** half per interaction: one small record per tool call at `workspace/activity/ledger/<date>/<tool_call_id>` with tag `ledger` (tool, status, duration, whether memory was read/written for the task). Announced failure, never silent. After an edit tool (`write_file`, `patch`, …) on a file inside a git repo it also asks `GET /v1/code/<repo>/impact?file=` and drops one bounded line into `~/.hermes/state/amem-impact/<task>.impact` (NEED-021) |
| `agent-memory-write.sh` | `on_session_end` | 15 s | cannot block (event is not blocking); retries, then says so loudly on stderr | saves the task record (session/task identity and outcome — the event carries no response text by design) |
| `agent-memory-mcp.py` | MCP stdio bridge | — | — | makes amem's REST surface pullable as Hermes tools mid-task (see [`MCP.md`](MCP.md)): `health`, `search`, `store`, `store-global` |

Registration in `~/.hermes/config.yaml` (abridged):

```yaml
hooks:
  pre_llm_call:
    - command: ~/.hermes/hooks/agent-memory-pre.sh
      timeout: 15
  on_session_end:
    - command: ~/.hermes/hooks/agent-memory-write.sh
      timeout: 15
  pre_tool_call:
    - command: ~/.hermes/hooks/agent-memory-gate.sh
      timeout: 90
      fail_closed: true
  post_tool_call:
    - command: ~/.hermes/hooks/agent-memory-ledger.sh
      timeout: 10
```

## 2. What the hooks write (and why it is telemetry)

- `workspace/activity/gate/<date>/<session>` — task START / END gate envelopes (the mandatory
  record the gate writes before letting a tool run).
- `workspace/activity/ledger/<date>/<tool_call_id>` — one row per tool call (tag `ledger`).
- `workspace/activity/…` are **telemetry**: excluded from the concept graph, from entity
  extraction and from the coverage metric (register DEF-004). `AGENT_MEMORY_TELEMETRY=0`
  (`false|off|no`) makes the service accept these writes with 200 but store nothing (no embed,
  no index, no graph).
- Knowledge records are written by the agent explicitly (insights / upsert / synthesis) — the
  hooks never convert prose into knowledge.

## 2b. Measured hook cost and behaviour (2026-12-17)

The Opus review measured the pre hook at median 1.3-1.9 s per turn (p90 7.6 s, max 25.2 s over 30 days) — the
server answers in ~7 ms; the cost was hook-local (the payload re-serialised five times with jq and two HTTP
calls). The 2026-12-17 change parses the payload once and asks only `graph-lane` when it returns relations:
a synthetic run took 250 ms and logged `qclass`, `tel_slots` and `keys`. Re-measure on real firings before
quoting a new median. The full defect list is `OPUS-REVIEW-context-quality-paper-2026-12-17.md`.

## 3. Sync and verification

The live file is the authority; the repository copy exists so an edit is reviewable:

```bash
cp -p ~/.hermes/hooks/agent-memory-pre.sh deploy/hermes/agent-memory-pre.sh
cmp -s ~/.hermes/hooks/agent-memory-pre.sh deploy/hermes/agent-memory-pre.sh && echo identical
sha256sum deploy/hermes/agent-memory-pre.sh | cut -c1-16
```

After editing a hook, Hermes' hook allowlist records an approval mtime for the script; a changed
file whose recorded approval is stale is skipped silently. Refresh the allowlist record, then
verify in a **new** session and read the ledger/firing log — never trust a doctor command alone:

```bash
hermes chat -v -q 'Say only OK' 2>&1 | grep -E '\[amem\]'
tail -3 ~/.hermes/state/amem-hook-firings.log
```

Budget ≥900 s for a check that runs a real session: the hook costs ~80–190 ms, but the session
startup dominates.

## 4. Disable / troubleshoot

| need | how |
|---|---|
| remove graph context from prompts | `AGENT_MEMORY_GRAPH_IN_CONTEXT=0` (no file edit) |
| stop storing telemetry rows | `AGENT_MEMORY_TELEMETRY=0` on the service unit |
| a hook slows or breaks a turn | the pre/ledger/write hooks fail open by design; the gate fails **closed** on purpose — if amem is down, tool calls are refused until it is back. Check `curl` on `/v1/health`, the bearer token file, and `~/.hermes/state/amem-hook-firings.log` |
| hook edits have no effect | allowlist mtime stale (see §3), or the Hermes process started before the edit — hooks are read at process start |
| wrong service URL | `AGENT_MEMORY_URL` in the hook environment |

The client-side telemetry filter in `agent-memory-pre.sh` is now defence in depth: the service
itself excludes `workspace/activity/*` from the retrieval ranking by default (DEF-053).
