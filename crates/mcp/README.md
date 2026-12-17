# agent-memory-mcp

The **MCP tool surface** for agent-memory — a **library**, not a service. It no longer ships a
binary: the MCP router is mounted by `agent-memory-server` at `/mcp` and served by the single
process on one port over the same store as the REST routes (the retired two-process design is
history in [`../../docs/ops/RETIRED-two-process-topology.md`](../../docs/ops/RETIRED-two-process-topology.md)).

## Depends on / must never depend on

- Depends on: `agent-memory-core` (with `entity-graph` / `code-index` features for graph and
  code tools), `rmcp`, `axum`.
- Must never depend on: `agent-memory-server` (enforced by `cargo xtask deps-check`).

## What it provides

```rust
agent_memory_mcp::build_router(
    memory: Arc<dyn MemoryService>,
    bearer_token: Option<String>,
) -> axum::Router        // nests the rmcp StreamableHttpService at /mcp
```

Tools are grouped in three feature-gated modules inside `tools.rs` (`core_tools` always,
`graph_tools` behind `entity-graph`, `code_tools` behind `code-index`) so every feature
combination compiles. The live surface has 19 tools: `store_insight`, `search_memory`,
`retrieve_by_tag`, `catalog_memory`, `upsert_insight`, `consolidate_memory`, `graph_lane`,
`health_check`, `get_item`, `delete_item`, `related_memory`, `graph_context`, `graph_node`,
`graph_path`, `graph_topics`, `graph_stats`, `code_files`, `code_facts`, `code_purge`.

## Test

```bash
cargo test -p agent-memory-mcp --all-features --no-fail-fast
cargo check -p agent-memory-mcp                      # without features
cargo check -p agent-memory-mcp --features entity-graph
cargo check -p agent-memory-mcp --features code-index
```
