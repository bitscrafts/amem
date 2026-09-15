# agent-memory-server

REST API (axum) shell around `agent-memory-core`. Thin transport layer only:
all logic lives in `agent-memory-core`; this crate wires `AgentMemory` to HTTP.

## Endpoints

Base URL: `http://<host>:7420/v1`

| Method | Path | Auth | Description |
|--------|------|------|-------------|
| `GET` | `/health` | none | Liveness probe — always returns `{"status":"ok","timestamp":"..."}` |
| `POST` | `/memory/{topic}/insights` | bearer | Store or overwrite a memory item |
| `GET` | `/memory/{topic}/search?q=&k=` | bearer | Hybrid RRF semantic search |
| `GET` | `/memory/{topic}/tag/{tag}` | bearer | Retrieve items by tag |
| `POST` | `/memory/consolidate` | bearer | Trigger decay/merge/eviction pass |

### Request / Response shapes

**POST /v1/memory/{topic}/insights**
```json
{
  "key": "my-insight-001",
  "content": "Process pooling gives 10x speedup in Orki.",
  "tags": ["performance", "process-pooling"],
  "related_topics": ["pi-agent-rust"],
  "scope": {"type": "topic"},
  "importance": 0.8
}
```
Response: `{"key": "my-insight-001"}`

**GET /v1/memory/{topic}/search?q=hybrid+retrieval&k=5**
```json
[
  {"key": "...", "content": "...", "score": 0.87, "metadata": {...}},
  ...
]
```

**POST /v1/memory/consolidate**
```json
{"half_life_days": 29.5, "decay_floor": 0.05, "archive_grace_days": 14.0}
```
Response: `ConsolidationReport` (duplicates_merged, conflicts_detected, memories_archived, ...)

## Authentication

Set `AGENT_MEMORY_BEARER_TOKEN` (or `--bearer-token` CLI flag). When set, all routes
except `/v1/health` require `Authorization: Bearer <token>`. When unset, all routes
are open.

## Implementation Status

All route handlers are implemented. `cargo test --workspace` passes 35 tests (1 ignored).

See [`src/routes/README.md`](src/routes/README.md) for detailed handler and auth documentation.

## Testing

```bash
# Run all server tests
cargo test -p agent-memory-server

# Run the full workspace test suite
cd crates/agent-memory && cargo test --workspace
```

Three integration tests in `tests/http_smoke.rs`:
- `test_health_never_requires_auth` — health endpoint bypasses auth even when bearer token is set
- `test_insights_roundtrip_via_oneshot` — store + search round-trip via in-process oneshot
- `test_bind_addr_and_port_from_env` — real `TcpListener::bind("127.0.0.1:0")` + raw HTTP GET

Tests drive the axum `Router` in-process via `tower::ServiceExt::oneshot` (no real socket)
except for the one ephemeral-port bind test.
