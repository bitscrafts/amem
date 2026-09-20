# agent-memory-mcp

The **MCP tool surface** for agent-memory — as a **library**, not a service.

> **This crate no longer ships a binary (spec-01 Phase 2, 2026-09-20).** It used
> to be a standalone MCP server on port **7421** with its own `redb` store. That
> is retired: the MCP router is now mounted into `agent-memory-server` at `/mcp`
> and served by the **one** process on **7420**, over the **same** store as the
> REST routes. The old separate server read an empty store, so MCP clients saw
> none of the real knowledge — see
> [`../docs/ops/RETIRED-two-process-topology.md`](../docs/ops/RETIRED-two-process-topology.md).

## What it provides

A single construction seam:

```rust
agent_memory_mcp::build_router(
    memory: Arc<dyn MemoryService>,
    bearer_token: Option<String>,
) -> axum::Router        // nests the rmcp StreamableHttpService at /mcp
```

`agent-memory-server` merges that router into its own **over the same
`Arc<dyn MemoryService>`**, which is what makes a second store unrepresentable.

## Tools

Seven tools, delegating to `agent-memory-core`:

| Tool | Purpose |
|---|---|
| `store_insight` | Persist a memory item (key, content, tags, scope, importance, insight_type) |
| `search_memory` | Hybrid RRF semantic + BM25 search, scoped to a topic, optional type filter |
| `retrieve_by_tag` | List items carrying a tag, most-recent first |
| `catalog_memory` | Compact catalog for a topic (key, title, type, tags, importance) |
| `upsert_insight` | Insert, or enrich an existing key (merge content/tags) |
| `consolidate_memory` | Run one decay/merge/eviction pass |
| `health_check` | Liveness probe |

## Endpoint

**`http://<host>:7420/mcp`** — the same port as the REST API.

```bash
curl -s -X POST http://10.10.10.217:7420/mcp \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/call",
       "params":{"name":"catalog_memory","arguments":{"topic":"workspace"}}}'
```

There is **no** `:7421` and no `AGENT_MEMORY_MCP_BIND_PORT` any more. The transport
is the server's single listener; the bind address and port are configured
**once**, on the server (`AGENT_MEMORY_BIND_ADDR` / `AGENT_MEMORY_BIND_PORT`).

## Option parity with REST

`consolidate_memory` accepts the **same option set as the REST endpoint**,
including `rescore_importance`, `cosine_merge_threshold`, `cosine_llm_threshold`,
`disable_llm`, and a per-request `llm_config`. Both surfaces convert to
`ConsolidateOptions` through **one shared mapping**
(`ConsolidateMemoryInput::into_core_options`), built as an exhaustive struct
literal — so adding a field to the core options type stops the workspace
compiling until it is accepted on both surfaces at once.

Previously the tool silently accepted **five fewer** options than REST (it had no
`deny_unknown_fields`, so an unknown option was dropped without error) — the two
surfaces could disagree with no signal. That is why parity is now enforced by
construction rather than by keeping two lists in step.

The `llm`-gated fields are carried by enabling the crate's `llm` feature (a
forward to `agent-memory-core/llm`), not by dropping them from the schema.

## Testing

- `tests/mcp_smoke.rs` — drives the tool handlers directly against a
  `MockEmbedder`-backed `AgentMemory`, and drives the stateless Streamable HTTP
  contract in-process via `tower::ServiceExt::oneshot` (no socket).
- `tests/consolidate_parity.rs` — asserts the MCP surface's option set matches
  REST's.

## Install / operate

See [`../docs/ops/USING-AMEM.md`](../docs/ops/USING-AMEM.md) and
[`../docs/ops/single-process-deploy-caveats.md`](../docs/ops/single-process-deploy-caveats.md).
