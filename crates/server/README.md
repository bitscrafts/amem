# agent-memory-server

The `amem` binary: REST API (axum) and MCP (`/mcp`) in one process on one port over one store.
Thin transport layer plus CLI; all logic lives in `agent-memory-core` / `agent-memory-mcp`.

## Depends on / must never depend on

- Depends on: `agent-memory-core`, `agent-memory-mcp`, `axum`, `clap`, `tokio`.
- Must never depend on anything outside the workspace DAG (enforced by `cargo xtask deps-check`).

## Endpoints (port 7420)

| Method | Path | Auth | Description |
|---|---|---|---|
| GET | `/v1/health` | none | Liveness, build id, item counts, index state |
| POST | `/v1/memory/:topic/insights` | bearer | Store or overwrite a memory item |
| POST | `/v1/memory/:topic/upsert` | bearer | Upsert by key |
| GET | `/v1/memory/:topic/search?q=&k=` | bearer | Hybrid search (BM25 + vector + RRF, optional graph lanes) |
| GET/DELETE | `/v1/memory/:topic/items/*key` | bearer | Read / archive a single item |
| GET | `/v1/memory/:topic/tag/:tag` | bearer | Items by tag |
| GET | `/v1/memory/:topic/catalog` | bearer | Topic catalogue |
| GET | `/v1/memory/:topic/related` | bearer | Related items |
| GET | `/v1/memory/:topic/graph-lane` | bearer | Graph lane retrieval |
| POST | `/v1/memory/consolidate` | bearer | Consolidation pass |
| GET | `/v1/graph/{stats,topics,path}` / `/v1/graph/node/:name` | bearer | Entity graph navigation |
| POST/GET | `/v1/code/:repo/facts`, `/v1/code/:repo`, `/v1/code/:repo/files` | bearer | Code graph index and facts |
| — | `/mcp` | bearer | MCP streamable HTTP (19 tools) |

## Configuration

Environment variables (see the top-level README for the full table):
`AGENT_MEMORY_BIND_ADDR`, `AGENT_MEMORY_BIND_PORT`, `AGENT_MEMORY_DATA_DIR` (required,
absolute), `AGENT_MEMORY_BEARER_TOKEN`, `AGENT_MEMORY_INSECURE_NO_AUTH`,
`AGENT_MEMORY_ENTITY_GRAPH`, `AGENT_MEMORY_CONCEPT_GRAPH`, `AGENT_MEMORY_TELEMETRY`,
`AGENT_MEMORY_LLM_API_KEY`.

Default features: `entity-graph`, `code-index`; `llm` is opt-in.

## Test

```bash
cargo test -p agent-memory-server --all-features --no-fail-fast
```
