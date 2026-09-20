# agent-memory-mcp — source modules

Since spec-01 Phase 2 this crate is **library-only**. The standalone MCP
binary (second process, port 7421, own redb under `data/mcp`) was removed;
the single `amem` binary (`agent-memory-server`) mounts the router built here
at `/mcp` over its own `Arc<dyn MemoryService>` — one process, one port, one
store. See `../../docs/ops/SINGLE-PROCESS-TOPOLOGY.md`.

## Module overview

```
src/
├── config.rs  — clap-derived CLI / environment configuration (McpConfig),
│                retained as library API from the former standalone binary.
├── lib.rs     — library target: exposes the public modules plus build_router,
│                the single place where the rmcp Streamable HTTP transport is
│                configured (used by the amem server's route composition and
│                by the integration tests, so both see identical transport
│                behaviour).
└── tools.rs   — rmcp ServerHandler with all MCP tool definitions.
```

## How it is served

There is no separate listener and no mode selection: `agent-memory-server`'s
`routes::build_router` merges `agent_memory_mcp::build_router(memory,
bearer_token)` into its axum router, passing the **same**
`Arc<dyn MemoryService>` the REST handlers use. MCP writes are therefore
immediately visible to REST reads and vice versa — by construction, not by
configuration. (The former proxy/local mode fork, selected by an
environment variable, is gone: it was the defect that let MCP clients write
into an isolated, empty store.)

## Bearer token

The optional bearer token is passed to `AgentMemoryTools` by the server from
its own configuration (`AGENT_MEMORY_BEARER_TOKEN`, the same variable the
REST surface uses). Each non-trivial tool checks the `Authorization: Bearer`
header it receives from the transport before acting; `health_check` never
requires auth.

## Transport: stateless Streamable HTTP

The service runs the rmcp Streamable HTTP transport in **stateless mode** (the
only mode — there is no configuration flag):

- No `Mcp-Session-Id` is issued or required; every POST is self-contained.
- Responses are direct `Content-Type: application/json` (`json_response`
  mode), not SSE framing.
- Restarting the server never invalidates clients — there are no sessions to
  lose, so the stateful-mode failure "Not Found: Session not found" cannot
  occur.

Rationale: this is a pure request/response tool server (7 tools, no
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
| `consolidate_memory` | every `ConsolidateOptions` field (half_life_days?, decay_floor?, cosine thresholds?, rescore_importance?, llm_config?, disable_llm?, …) | Run one decay/merge/eviction pass; option set is shared with the REST `POST /v1/memory/consolidate` body via `into_core_options` (spec-01 Phase 2, R12). |
| `health_check` | — | Liveness probe; always responds `ok`. |

## Architecture diagram

```mermaid
flowchart TD
    client["MCP client (Claude Code / LLM)"]
    amem["amem — one process (:7420)"]
    rest["REST routes /v1/*"]
    mcp["MCP tool surface /mcp"]
    db[("redb database\ndata/rest")]

    client -- "MCP tool call" --> mcp
    mcp --> amem
    rest --> amem
    amem --> db
```

See `../../ARCHITECTURE.md` for the full system diagram and
`../../docs/ops/SINGLE-PROCESS-TOPOLOGY.md` for the Phase-2 process topology.
