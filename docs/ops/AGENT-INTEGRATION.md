# Using amem from any agent (not only one host agent)

`amem` is agent-agnostic: one process serves a **REST API** at `/v1/*` and an **MCP surface** at
`/mcp` on one port over one store. This guide configures amem once and shows how any agent
connects — MCP client, curl/REST script, or an agent with a prompt-time hook.

## 1. Configure the server (`amem.json`)

```json
{
  "bind": {"addr": "0.0.0.0", "port": 7420},
  "data_dir": "/absolute/path/to/store",
  "auth": {"bearer_token": "long-random-token"},
  "allowed_hosts": ["localhost", "127.0.0.1", "::1", "amem.internal"],
  "features": {"entity_graph": true, "concept_graph": true, "telemetry": true}
}
```

- `bind.addr` `0.0.0.0` (or a LAN address) makes it reachable from other machines; a non-loopback
  bind **requires** a bearer token (the server refuses otherwise unless
  `auth.insecure_no_auth: true`).
- `allowed_hosts` must include every hostname/IP agents use to reach the MCP endpoint (the
  transport validates the `Host` header). REST routes are not Host-filtered.
- Full key reference, precedence and `amem config show|check`: [`CONFIG.md`](CONFIG.md).

## 2. Connect an MCP client (over HTTP)

Every streamable-HTTP MCP client takes a URL and an authorization header:

- **URL:** `http://<host>:7420/mcp`
- **Header:** `Authorization: Bearer <token>`
- Protocol: MCP streamable HTTP, JSON-RPC 2.0, **stateless** (no session).
- Tools: 19, listed in [`MCP.md`](MCP.md) (`search_memory`, `store_insight`, `graph_context`,
  `graph_lane`, `graph_stats`, …). A build without `entity-graph`/`code-index` exposes fewer.

Generic client configuration shape (names vary per client — check its own docs):

```json
{
  "mcpServers": {
    "amem": {
      "url": "http://<host>:7420/mcp",
      "headers": {"Authorization": "Bearer <token>"}
    }
  }
}
```

Examples by family (verify flags against the installed version):

- Claude Code CLI: `claude mcp add --transport http amem http://<host>:7420/mcp --header "Authorization: Bearer <token>"`
- Codex-style TOML (`~/.codex/config.toml`): an `[mcp_servers.amem]` table with `url` and a
  bearer-header field for the installed version.
- Any stdio-only client: run the repository's stdio bridge instead (it speaks REST to the same
  server; 4 tools `health`, `search`, `store`, `store-global`):

```json
{
  "mcpServers": {
    "amem": {
      "command": "python3",
      "args": ["/path/to/agent-memory-mcp.py"],
      "env": {"AGENT_MEMORY_URL": "http://<host>:7420", "AGENT_MEMORY_TOKEN_FILE": "/path/to/amem-bearer"}
    }
  }
}
```

## 3. Connect over REST (scripts, any language)

```bash
H=http://<host>:7420; T=<token>
curl -s $H/v1/health                                            # unauthenticated liveness + coverage
curl -s -H "Authorization: Bearer $T" "$H/v1/memory/workspace/search?q=query&k=5"
curl -s -H "Authorization: Bearer $T" -H 'Content-Type: application/json' \
  -X POST "$H/v1/memory/workspace/insights" \
  -d '{"key":"my-key","content":"what to remember","tags":["type:insight"],"importance":0.7}'
curl -s -H "Authorization: Bearer $T" "$H/v1/memory/workspace/graph-context?q=query&k=5"
curl -s -H "Authorization: Bearer $T" "$H/v1/graph/stats"
```

`GET /v1/health` reports `status`, `build`, `store`, `vector_index.phase`, `flags` and
`graph_coverage` (knowledge items, covered items, ratio, telemetry split). Every other route needs
the bearer token.

## 4. Prompt-time context (the push pattern)

An agent gets context **before** calling tools if its host supports a prompt hook. The pattern the
Hermes hooks use, reusable by any agent runtime:

1. Before each model call, `GET /v1/memory/workspace/search?q=<task terms>&k=3` (3 s timeout).
2. `GET /v1/memory/workspace/graph-context?q=<task terms>&k=5` (3 s timeout; entities + relations,
   bounded block) — call it even if the search returned nothing.
3. Inject the results into the prompt; fail open (a down service must not block the agent; the
   mandatory tool gate is what can block).
4. After tool calls, optionally write one small telemetry row (`workspace/activity/ledger/<date>/<id>`,
   tag `ledger`); at session end store the task record (task id + outcome, not prose).

The Hermes implementation is in `deploy/hermes/agent-memory-pre.sh` (search + graph injection),
`agent-memory-gate.sh` (mandatory query + task-start record before tools), `agent-memory-ledger.sh`
(per-tool ledger) and `agent-memory-write.sh` (session end); they stay shell scripts because they
belong to that host, and [`HOOKS.md`](HOOKS.md) documents their contract. Another host can either
copy that contract or rely purely on MCP tools (pull).

## 5. Checklist

- `amem config check` passes; `GET /v1/health` shows `status: ok` and `graph_coverage.available: true`.
- The agent's hostname/IP is in `allowed_hosts` (MCP) and the client sends the bearer token.
- `GET /v1/health` without a token returns 200; any other route without a token returns 401.
- `tools/list` on `/mcp` shows the expected tool count for the deployed build.

## Evaluation reads: `X-Amem-No-Track`

A read is not free: `GET /v1/memory/<topic>/items/<key>` records a read and a search records
surfacings, both moving the item's decay clock. A harness or benchmark that measures retrieval
should send `X-Amem-No-Track: 1` (header on REST or MCP requests): the server scopes the request
with `agent_memory_core::tracking::scope_no_track`, the counters are not written, the item is
still returned.

## Cross-topic search: the `_all` topic

`GET /v1/memory/_all/search?q=...&k=...` disables the topic visibility filter: every live item
is a candidate, so topic-scoped knowledge (`hermes/*`, `amem/*`) is reachable without knowing
which topic holds it. Any other topic name keeps the exact-topic/global/shared visibility rule.
The Hermes pre hook searches `_all` (DEF-047).

## Code graph pull (after an edit)

`GET /v1/code/<repo>/impact?file=<path>` answers "what calls what this file defines" over the
indexed repo (same shape as MCP `code_impact`; `null` report when the file has no indexed symbols).
The Hermes ledger hook uses it to leave a one-line impact note for the next prompt.
