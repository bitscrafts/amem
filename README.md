# agent-memory

Compact, pure-Rust persistent memory service for agentic LLM implementations.
Self-contained: embedded vector search, BM25 full-text, and concept-graph retrieval —
no external services required for local development.

## Crates

| Crate | Description | Port |
|-------|-------------|------|
| [`agent-memory-core`](agent-memory-core/) | Library: storage, retrieval, consolidation | — |
| [`agent-memory-server`](agent-memory-server/) | REST API (axum) | 7420 |
| [`agent-memory-mcp`](agent-memory-mcp/) | MCP server (rmcp Streamable HTTP) | 7421 |

## Architecture

See [ARCHITECTURE.md](ARCHITECTURE.md) for mermaid diagrams (topology, module graph,
write/read/consolidation flows, redb ER schema, deployment).

## Implementation Plan

See [PLAN.md](PLAN.md) for staged implementation order and progress log.

## Research Documentation

See [docs/agent-memory/](../../docs/agent-memory/README.md) for motivation,
references, experiments, and findings.

## Building

This is a **standalone Cargo workspace** (deliberately not a member of the root
`on-research` workspace):

```bash
cd crates/agent-memory

# Type-check all crates (fast, use during development)
cargo check --workspace

# Run tests
cargo test --workspace

# Lint
cargo clippy --workspace -- -D warnings

# Optional features
cargo check --workspace --features agent-memory-core/qdrant
cargo check --workspace --features agent-memory-core/fastembed-onnx
cargo check --workspace --features agent-memory-core/client
```

**Do not run `cargo build --release` during development** — it takes 20–40 minutes on
this machine. Use `cargo check` for fast feedback. Release builds run inside the
container builder stage (`podman-compose build`) on lnx, not on the Mac.

## Deployment (lnx)

```bash
# Sync source to lnx
./.claude/skills/research-evolver/sync-to-remote.sh agent-memory

# Build and start on lnx
ssh mvcorrea@lnx "cd podman/PROJECTS/on-research/experiments/agent-memory && \
  podman-compose build && podman-compose up -d"
```

Both ports (7420 REST, 7421 MCP) must be exposed on the tailnet for Mac reachability.

## Configuration

All configuration is via environment variables (or CLI flags via clap):

| Variable | Default | Description |
|----------|---------|-------------|
| `AGENT_MEMORY_BIND_ADDR` | `0.0.0.0` | Bind address for REST server |
| `AGENT_MEMORY_BIND_PORT` | `7420` | Port for REST server |
| `AGENT_MEMORY_MCP_BIND_ADDR` | `0.0.0.0` | Bind address for MCP server |
| `AGENT_MEMORY_MCP_BIND_PORT` | `7421` | Port for MCP server |
| `AGENT_MEMORY_DATA_DIR` | `./data` | Directory for redb, tantivy index, concept graph |
| `AGENT_MEMORY_BEARER_TOKEN` | _(none)_ | Optional bearer token (all routes except health) |
| `FASTEMBED_CACHE_DIR` | `.fastembed_cache` | Directory for AllMiniLML6V2 ONNX model weights (~23 MB) |

> **Note on separate data directories**: `redb` allows only one writer process per
> database file. When running both services, each must have its own `AGENT_MEMORY_DATA_DIR`
> (e.g. `/data/rest` and `/data/mcp`). The `FASTEMBED_CACHE_DIR` can be shared
> (model weights are read-only after download).

## Status

**Fully implemented and deployed** (2026-07-04); optimization campaign complete
(2026-07-11). 35 tests pass, 1 ignored (fastembed real-model test). Both services
are live on lnx:
- `agent-memory-rest` → `http://lnx:7420` (REST, healthy)
- `agent-memory-mcp`  → `http://lnx:7421/mcp` (MCP Streamable HTTP, stateless, healthy)

Recent improvements (2026-07-11):
- Persistence: embeddings durably stored in redb VECTORS table, HNSW rebuilt at startup
- Write path: tantivy commits batched (background task, 500ms window or >=64 docs)
- Search: BM25 + HNSW lanes run in parallel via tokio::join!
- Quantization: int8 scalar quantization now active (was fitted but unused), 4x memory
  reduction for side map
- MCP: upgraded rmcp 2.1.0 → 2.2.0, stateless mode eliminates session timeouts
- API: new `flush()` method for explicit read-after-write visibility (rare use case)
