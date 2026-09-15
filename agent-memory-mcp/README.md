# agent-memory-mcp

MCP server exposing `agent-memory-core`'s persistent memory operations as
Model Context Protocol (MCP) tools. Designed for concurrent multi-agent
access — uses the rmcp Streamable HTTP transport (not stdio), so multiple
agents can call it simultaneously over a single persistent endpoint.

## Architecture

```
MCP clients (LLM agents)
       |
       | HTTP (MCP Streamable HTTP transport)
       v
agent-memory-mcp  (this crate, port 7421)
       |
       | Rust API (in-process)
       v
agent-memory-core (storage + vector + BM25 + graph)
```

This crate is a thin shell. No algorithmic logic lives here — all storage,
embedding, retrieval, and consolidation logic lives in `agent-memory-core`.
See [PLAN.md](../PLAN.md) and [ARCHITECTURE.md](../ARCHITECTURE.md) for
the full system architecture.

## Transport

**rmcp Streamable HTTP** — the MCP 2025-06-18 Streamable HTTP transport,
served at `/mcp`. This transport supports:

- Multiple concurrent sessions (one per `initialize` client).
- Standard HTTP/1.1 and HTTP/2 with SSE for server-push.
- Stateful session management via `Mcp-Session-Id` headers.

Port: **7421** (default). Configure via `AGENT_MEMORY_MCP_BIND_PORT`.

The companion REST server (`agent-memory-server`) runs on port **7420**.
**Each service must use its own `AGENT_MEMORY_DATA_DIR`** — `redb` allows only
one writer process per database file. When deploying both services, point them
to separate subdirectories (e.g. `/data/rest` and `/data/mcp`).

## MCP Tools

| Tool | Description |
|---|---|
| `store_insight` | Persist a new memory item (key, content, topic, tags, scope, importance). Embeds content and indexes for BM25 + vector + graph retrieval. |
| `search_memory` | Hybrid RRF semantic+BM25 search scoped to a topic. Returns scored results in descending relevance order. |
| `retrieve_by_tag` | List memory items carrying a specific tag, most-recent first. |
| `consolidate_memory` | Run a decay/merge/eviction consolidation pass over all stored items. Returns a `ConsolidationReport`. |
| `health_check` | Liveness probe. Returns `{"status":"ok","timestamp":"..."}`. Never requires auth, never touches storage. |

### Tool schemas

Input schemas are derived from Rust structs via `schemars::JsonSchema`.
See `src/tools.rs` for the full field descriptions.

**`store_insight`** input:
```json
{
  "key":        "my-insight-key",
  "content":    "Process pooling gives 10x speedup.",
  "topic":      "orki-orchestration",
  "tags":       ["performance", "process-pooling"],
  "scope":      "topic",
  "importance": 0.8
}
```

**`search_memory`** input:
```json
{
  "query": "process pooling speedup",
  "topic": "orki-orchestration",
  "k":     10
}
```

**`retrieve_by_tag`** input:
```json
{
  "tag":   "performance",
  "limit": 20
}
```

**`consolidate_memory`** input (all fields optional, default values shown):
```json
{
  "half_life_days":             29.5,
  "decay_floor":                0.05,
  "archive_grace_days":         14.0,
  "merge_similarity_threshold": 0.95,
  "recalibrate_quantizer":      false
}
```

**`health_check`** input: `{}` (empty — no arguments).

## Authentication

Optional bearer token. Set `AGENT_MEMORY_BEARER_TOKEN` to enable. When set,
every tool call except `health_check` must include a matching
`Authorization: Bearer <token>` HTTP header.

**Implementation note**: bearer auth is checked inside each tool handler via
`rmcp::model::Extensions` (the always-succeeds MCP context extractor). In real
HTTP transport, `exts.get::<axum::http::request::Parts>()` returns the HTTP
request parts, from which the `Authorization` header is extracted. In direct
test calls (no HTTP context), the extractor returns `None` and requests are
rejected if a token is configured — which is the intended test behaviour for
`test_bearer_token_rejects_unauthorized`.

## Configuration

| Environment variable | CLI flag | Default | Description |
|---|---|---|---|
| `AGENT_MEMORY_MCP_BIND_ADDR` | `--bind-addr` | `0.0.0.0` | Listen address |
| `AGENT_MEMORY_MCP_BIND_PORT` | `--bind-port` | `7421` | Listen port |
| `AGENT_MEMORY_BEARER_TOKEN` | `--bearer-token` | _(none)_ | Auth token |
| `AGENT_MEMORY_DATA_DIR` | `--data-dir` | `./data` | Persistent storage directory |

## Build and Run

```bash
# From the agent-memory workspace root
cd crates/agent-memory

# Check compilation (fast)
cargo check -p agent-memory-mcp

# Build the binary (slow on this machine — see CLAUDE.md)
cargo build -p agent-memory-mcp

# Run with defaults (port 7421, no auth, ./data storage)
cargo run -p agent-memory-mcp

# Run with custom config
AGENT_MEMORY_MCP_BIND_PORT=7421 \
AGENT_MEMORY_BEARER_TOKEN=secret \
AGENT_MEMORY_DATA_DIR=/var/lib/agent-memory \
cargo run -p agent-memory-mcp
```

## Connecting an MCP Client

The server listens at `http://<host>:7421/mcp`.

Example: Claude Desktop `claude_desktop_config.json`:
```json
{
  "mcpServers": {
    "agent-memory": {
      "url": "http://localhost:7421/mcp",
      "transport": "streamable-http"
    }
  }
}
```

Example: rmcp Rust client:
```rust
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;

let config = StreamableHttpClientTransportConfig {
    uri: "http://localhost:7421/mcp".parse().unwrap(),
    ..Default::default()
};
```

## Testing

```bash
# Run only MCP tests
cargo test -p agent-memory-mcp

# Run the full workspace suite
cd crates/agent-memory && cargo test --workspace
```

Three integration tests in `tests/mcp_smoke.rs`:
- `test_health_check_tool` — liveness, no auth, status ok
- `test_store_and_search_roundtrip` — store an insight, search retrieves it
- `test_bearer_token_rejects_unauthorized` — tool calls rejected when token set; health always passes

## Status

All five tool handlers are implemented and tested. `cargo test --workspace` passes
35 tests (1 ignored — fastembed real-model test).

Both REST and MCP services are deployed on lnx via `podman-compose` and verified
healthy. See [PLAN.md](../PLAN.md) for the full implementation and deployment log.
