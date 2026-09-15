# agent-memory-mcp — source modules

This directory contains the three source modules that make up the
`agent-memory-mcp` binary.

## Module overview

```
src/
├── main.rs    — binary entry point: constructs the memory backend (proxy or
│               local) and starts the axum / rmcp Streamable HTTP server.
├── config.rs  — clap-derived CLI / environment configuration (McpConfig).
├── lib.rs     — library target: exposes the public modules plus build_router,
│               the single place where the rmcp Streamable HTTP transport is
│               configured (shared by main.rs and the integration tests).
└── tools.rs   — rmcp ServerHandler with all MCP tool definitions.
```

## Operating modes

The binary supports two mutually exclusive backends selected at startup:

### Proxy mode (recommended for production)

Activated when `AGENT_MEMORY_REST_URL` is set in the environment (e.g.
`http://agent-memory-rest:7420` in the Docker Compose network).

In proxy mode every MCP tool invocation is forwarded to the REST service via
`AgentMemoryClient`.  Both services therefore share the REST service's single
redb database, which means:

- MCP writes (via `store_insight`) are immediately visible to REST searches.
- The nightly consolidation cron (which calls `POST /v1/memory/consolidate`
  against the REST service) operates over all data, including items stored
  through MCP.
- No ONNX model is loaded — the MCP process is a thin proxy with a minimal
  memory footprint.

The bearer token for the REST service (if any) is read from
`AGENT_MEMORY_BEARER_TOKEN`, the same variable used by `agent-memory-server`.

### Local mode (single-process / development)

Used when `AGENT_MEMORY_REST_URL` is not set.  The binary opens its own redb
database at `AGENT_MEMORY_DATA_DIR` (default `./data`) and loads the
AllMiniLML6V2 ONNX model via `fastembed`.

In this mode the MCP database is isolated from the REST service.  Use it for
local development or in deployments where only MCP access is needed.

## Environment variables

| Variable | Required | Default | Description |
|---|---|---|---|
| `AGENT_MEMORY_REST_URL` | No | unset | When set, activates proxy mode. |
| `AGENT_MEMORY_BEARER_TOKEN` | No | unset | Bearer token forwarded to REST in proxy mode; checked against incoming MCP requests in both modes. |
| `AGENT_MEMORY_MCP_BIND_ADDR` | No | `0.0.0.0` | Listener bind address. |
| `AGENT_MEMORY_MCP_BIND_PORT` | No | `7421` | Listener port. |
| `AGENT_MEMORY_DATA_DIR` | No | `./data` | redb data directory (local mode only). |
| `FASTEMBED_CACHE_DIR` | No | system default | ONNX model cache (local mode only). |

## Transport: stateless Streamable HTTP

The server runs the rmcp Streamable HTTP transport in **stateless mode** (the
only mode — there is no configuration flag):

- No `Mcp-Session-Id` is issued or required; every POST is self-contained.
- Responses are direct `Content-Type: application/json` (`json_response`
  mode), not SSE framing.
- Restarting the server never invalidates clients — there are no sessions to
  lose, so the stateful-mode failure "Not Found: Session not found" cannot
  occur.

Rationale: this is a pure request/response tool server (5 tools, no
server-initiated messages). Sessions added no value and caused idle clients
to be reaped by rmcp's `LocalSessionManager` after its default 5-minute
keep-alive, as well as breaking all clients on every restart.

## MCP tools

All tools are registered on the `/mcp` path via rmcp Streamable HTTP.

| Tool | Input | Description |
|---|---|---|
| `store_insight` | key, content, topic, tags?, scope?, importance?, insight_type? | Persist or overwrite a memory item. insight_type automatically added as type:* tag. |
| `search_memory` | query, topic?, k, type_filter? | Hybrid RRF semantic + BM25 search, optionally filtered by insight type. |
| `retrieve_by_tag` | tag, limit | List items by tag, most-recent first. |
| `catalog_memory` | topic | Retrieve compact catalog (key, title, type, tags, importance) for a topic. |
| `upsert_insight` | key, content, topic, tags?, scope?, importance?, insight_type? | Insert or enrich a memory item; if key exists, merge content/tags. |
| `consolidate_memory` | half_life_days?, decay_floor?, … | Run one decay/merge/eviction pass. |
| `health_check` | — | Liveness probe; always responds `ok`. |

## Architecture diagram

```mermaid
flowchart TD
    client["MCP client (Claude Code / LLM)"]
    mcp["agent-memory-mcp\n(Streamable HTTP :7421)"]
    rest["agent-memory-rest\n(axum REST :7420)"]
    db[("redb database\n/data/rest")]

    client -- "MCP tool call" --> mcp
    mcp -- "AGENT_MEMORY_REST_URL set\n(proxy mode)" --> rest
    rest --> db
    mcp -. "AGENT_MEMORY_REST_URL unset\n(local mode, dev only)" .-> db
```

See `../../ARCHITECTURE.md` for the full system diagram.
