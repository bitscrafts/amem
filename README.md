# agent-memory

Compact, pure-Rust persistent memory service for agentic LLM implementations.
Self-contained: embedded vector search, BM25 full-text, and concept-graph retrieval —
no external services required for local development.

> **One process, one port, one store (spec-01 Phase 2, 2026-09-20).** The REST
> surface (`/v1/*`) and the MCP tool surface (`/mcp`) are served by a **single**
> binary on **7420**, over one shared store. The former separate MCP service on
> **7421** is retired — it ran against its own, empty store, so MCP clients saw
> none of the real knowledge. See `docs/ops/SINGLE-PROCESS-TOPOLOGY.md` and,
> for the full history of the discarded design,
> `docs/ops/RETIRED-two-process-topology.md`.

## Crates

| Crate | Description | Port |
|-------|-------------|------|
| [`agent-memory-core`](crates/core/) | Library: storage, retrieval, consolidation | — |
| [`agent-memory-server`](crates/server/) | The one binary (`amem`): REST + MCP | **7420** |
| [`agent-memory-mcp`](crates/mcp/) | MCP tool surface — **library only**, mounted by the server | (none) |

## Install and use

- **Install / operate**: [`docs/ops/USING-AMEM.md`](docs/ops/USING-AMEM.md)
  (plus `deploy/install.sh`).
- **Caveats worth reading first**: [`docs/ops/single-process-deploy-caveats.md`](docs/ops/single-process-deploy-caveats.md).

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
cargo check --workspace --features crates/core/qdrant
cargo check --workspace --features crates/core/fastembed-onnx
cargo check --workspace --features crates/core/client
```

**Do not run `cargo build --release` during development** — use `cargo check` for
fast feedback. Release builds are done **in the dev container**, then the binary
is copied to lnx (which has no Rust toolchain).

## Deployment (lnx)

**Native, one process.** Build in the dev container, copy the binary, install
with the script. The script runs **on the host**, so copy it there too (there is
no amem source checkout on lnx — only the binary is shipped):

```bash
cargo build --release -p agent-memory-server     # -> target/release/amem
scp target/release/amem deploy/install.sh deploy/systemd/amem.service \
    mvcorrea@10.10.10.217:/tmp/
ssh mvcorrea@10.10.10.217 'cd /tmp && ./install.sh --binary /tmp/amem'
```

`deploy/install.sh` stops and retires the old units, installs the binary and the
unit, enables boot-start, starts it, and prints the health body. Use
`--rollback` to restore the retired pair. Full sequence and verification:
[`docs/ops/USING-AMEM.md`](docs/ops/USING-AMEM.md); caveats:
[`docs/ops/single-process-deploy-caveats.md`](docs/ops/single-process-deploy-caveats.md).

Only **one** port needs to be reachable: **7420** serves both `/v1/*` (REST) and
`/mcp` (MCP).

## Configuration

All configuration is via environment variables (or CLI flags via clap):

| Variable | Default | Description |
|----------|---------|-------------|
| `AGENT_MEMORY_BIND_ADDR` | `0.0.0.0` | Bind address |
| `AGENT_MEMORY_BIND_PORT` | `7420` | Port — serves REST **and** MCP |
| `AGENT_MEMORY_DATA_DIR` | **required** | **The store** (redb, tantivy index, concept graph) — no default |
| `AGENT_MEMORY_BEARER_TOKEN` | _(none)_ | Optional bearer token (all routes except health) |
| `FASTEMBED_CACHE_DIR` | `.fastembed_cache` | AllMiniLML6V2 ONNX model weights (~23 MB) |

> **`AGENT_MEMORY_DATA_DIR` has NO default, and must be ABSOLUTE.** It used to
> default to the relative `./data`, so a bare invocation created and served an
> **empty store in the current directory** while reporting `{"status":"ok"}` —
> observed live: a bare `amem` run from `~` made `~/data` with 0 items and
> announced "ok". A warning was tried first and was not enough, so the argument
> is now **required** and a relative path is **refused before any store is
> opened**, leaving nothing behind. `amem --version` prints the build identity
> and `GET /v1/health` reports `store.data_dir` and `build` — check both.

> **Historical note, kept because it caused a real defect:** this table used to
> list `AGENT_MEMORY_MCP_BIND_PORT=7421` and carried the advice *"each service
> must have its own `AGENT_MEMORY_DATA_DIR`"*. That advice was the design that
> produced the two-store defect — the MCP surface read an empty store while REST
> held the real knowledge. Both are now impossible: there is one process and one
> store. See
> [`docs/ops/RETIRED-two-process-topology.md`](docs/ops/RETIRED-two-process-topology.md).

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
