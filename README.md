# agent-memory (`amem`)

[![ci](https://github.com/bitscrafts/amem/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/bitscrafts/amem/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)

A compact, pure-Rust persistent memory service for agentic LLM systems: one binary, one port, one
store. It keeps durable notes (`items`), retrieves them with hybrid search (BM25 + vector + RRF,
with optional graph lanes), consolidates duplicates and conflicts, and exposes the same surface
over REST (`/v1/*`) and MCP (`/mcp`).

No external services are required for local use: storage (redb), full-text search (tantivy),
vector search (embedded HNSW with int8 quantization), and the entity/code graphs all live in one
process and one data directory.

## Capabilities

- **Single binary, single store** — REST and MCP are mounted by the same process (`amem`) on one
  port (default 7420); the retired two-process/two-port design is documented as history in
  [`docs/ops/RETIRED-two-process-topology.md`](docs/ops/RETIRED-two-process-topology.md).
- **Durable store** — redb tables (`items`, `vectors`, `pending_vectors`, `archive`,
  `archive_versions`, `topic_index`, `global_keys`, `shared_index`, `tag_index`, `meta`, `usage`,
  plus graph tables `entity`, `relation`, `entity_by_item`, `relation_by_entity`, `code_files`).
  Writes are transactional; shutdown drains and flushes the derived indexes.
- **Hybrid retrieval** — tantivy BM25 + HNSW cosine fused with Reciprocal Rank Fusion, temporal
  decay, `retrieve_by_tag` / `catalog`, and optional graph lanes (`graph-context`, `graph-lane`
  with 1–3 hops; 6–10 ms and 11–18 ms measured live).
- **Derived-index integrity** — rebuilds open a write journal before snapshotting and replay
  writes that arrive during the rebuild; the HNSW graph is dumped to `hnsw-cache/` and restored
  on boot (≈1.3 s for 40 531 vectors measured); the full-text index repopulates from items when a
  version/doc-count mismatch is found.
- **Consolidation** — duplicate merge (lexical + cosine), conflict detection with optional LLM
  validation, decay/archive with a 2 %-per-run cap, multi-version archive, type-inference
  backfill, importance rescoring, synthesis, and an opt-in eviction (condense-before-delete).
- **Entity graph and code graph** — compiled in by default in the server (`entity-graph`,
  `code-index`): entity/relation extraction from knowledge items and a repository code index
  (`CODE_*` entities, `mentions` edges, remote indexing with tree-digest short-circuit).
- **Opt-in concept graph** — lexical concept co-occurrence graph, off by default
  (`AGENT_MEMORY_CONCEPT_GRAPH`).
- **Telemetry switch** — `workspace/activity/*` rows are telemetry: excluded from the concept
  graph and from extraction; `AGENT_MEMORY_TELEMETRY=0|false|off|no` stops storing them (accepted
  with 200, not embedded/indexed).
- **MCP surface** — 19 tools mirror the REST surface (items, search, tags, catalog, graph
  navigation, code facts, consolidation, health).
- **Measured write path** — p50 44 ms / p95 55 ms end-to-end with a real embedder; inside it the
  redb fsync is p50 4.4 ms / p95 6.7–7.8 ms and the other stages are microseconds
  ([`docs/ops/WRITE-STAGE-TIMERS-2026-12-16.md`](docs/ops/WRITE-STAGE-TIMERS-2026-12-16.md)).

## Repository layout

| Path | What it is |
|---|---|
| `crates/core` | `agent-memory-core` — library: storage, vector/fulltext indexes, retrieval, consolidation, graphs |
| `crates/codeidx` | `amem-codeidx` — Rust code indexing for the code graph |
| `crates/mcp` | `agent-memory-mcp` — the MCP tool surface (library, mounted by the server) |
| `crates/server` | `agent-memory-server` — the `amem` binary: REST + MCP |
| `xtask/` | standalone task runner (not a workspace member): gate, lint, dead-code, falsify, 450-line ratchet |
| `docs/` | documentation; index at [`docs/INDEX.md`](docs/INDEX.md) |
| `specs/` | numbered specs that drove the implementation |
| `docs/ops/` | operations, registers, reviews, measurements |

## Building and testing

This is a standalone Cargo workspace (edition 2024). `xtask` is deliberately outside the
workspace (so `cargo metadata` still shows exactly one binary target, `amem`).

```bash
cargo check --workspace --all-features --all-targets
cargo test --workspace --all-features --no-fail-fast
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features
```

The gate is the repo's single authority for "is the tree good". Every task is in `xtask`
(`cargo xtask <task>`):

```bash
cargo xtask gate            # usage-check, lint, fmt, lint-files, deps-check, doc-drift-check,
                            # features, dead-code, falsify, test, canary
cargo xtask ci              # the repo-side aggregate (no live service needed)
cargo xtask falsify         # plants a defect per gate, requires a named refusal, restores byte for byte
cargo xtask lint-files      # the 450-line per-file ratchet (baseline: docs/ops/LINE-LIMIT-BASELINE.tsv, empty)
cargo xtask deps-check      # workspace dependency DAG (core <- mcp <- server)
cargo xtask doc-drift-check # repo paths named in HANDOFF.md and relative markdown links must resolve
```

The full description of each task, what failure it was written for, and the falsification rule is
in [`docs/ops/XTASK-AND-GATE.md`](docs/ops/XTASK-AND-GATE.md). The `canary` task talks to a live
service and is only part of `gate`, not `ci`.

A commit requires the exact tree to have passed `cargo xtask gate`; the pre-commit hook compares
the staged tree hash with `_tmp/autonomy/gate-pass.txt`.

## Running

```bash
cargo build --release -p agent-memory-server
AGENT_MEMORY_DATA_DIR=/absolute/path/to/store ./target/release/amem
```

`AGENT_MEMORY_DATA_DIR` is required and must be absolute (a relative path is refused before any
store is opened). `amem --version` prints the build identity; `GET /v1/health` reports
`store.data_dir`, build id, item counts and index state.

### Configuration (`amem.json` + environment variables)

Settings come from a JSON file — precedence **CLI flag → environment variable → `amem.json` →
default**. The file is `--config <path>`, `AMEM_CONFIG`, or `~/.config/amem/amem.json` when it
exists; unknown keys and a relative `data_dir` are refused. `amem config check` validates it and
`amem config show [--json]` prints the effective value and origin of every key (secrets redacted).
Full reference: [`docs/ops/CONFIG.md`](docs/ops/CONFIG.md); other agents: [`docs/ops/AGENT-INTEGRATION.md`](docs/ops/AGENT-INTEGRATION.md).

```json
{
  "bind": {"addr": "0.0.0.0", "port": 7420},
  "data_dir": "/absolute/path/to/store",
  "auth": {"bearer_token": "***", "insecure_no_auth": false},
  "allowed_hosts": ["localhost", "127.0.0.1", "::1"],
  "features": {"entity_graph": true, "concept_graph": true, "telemetry": true},
  "llm": {"api_key": "***"}
}
```

Environment variables keep working (they win over the file):


| Variable | Default | Meaning |
|---|---|---|
| `AGENT_MEMORY_BIND_ADDR` | `0.0.0.0` | Bind address |
| `AGENT_MEMORY_BIND_PORT` | `7420` | Port — REST and MCP |
| `AGENT_MEMORY_DATA_DIR` | required, absolute | Store directory (redb, fulltext, concept graph, hnsw-cache) |
| `AGENT_MEMORY_BEARER_TOKEN` | unset | Bearer token for every route except `/v1/health` |
| `AGENT_MEMORY_INSECURE_NO_AUTH` | unset | Explicit no-auth switch for local development |
| `AGENT_MEMORY_ENTITY_GRAPH` | on with default features | Enable/disable entity/code graph surfaces |
| `AGENT_MEMORY_CONCEPT_GRAPH` | off | Opt-in lexical concept graph |
| `AGENT_MEMORY_TELEMETRY` | on | `0|false|off|no` stops storing `workspace/activity/*` telemetry rows |
| `AGENT_MEMORY_LLM_API_KEY` | unset | API key for optional LLM features (conflict validation, synthesis) |

Feature flags (core): `entity-graph`, `code-index`, `qdrant` (skeleton remote vector backend),
`fastembed-onnx` (real ONNX embeddings), `client` (REST client), `llm`. The server's default
features are `entity-graph` and `code-index`.

### Scheduled jobs (binary subcommands)

`amem job consolidate` runs the nightly consolidation the way the timer expects: it checks
`/v1/health`, POSTs `{"rescore_importance":true,"infer_types":true,"archive_grace_days":365,
"synthesise":true}` (override with `AMEM_CONSOLIDATE_OPTS`), rotates the 47 MB JSONL log (keep
4 gzip generations), appends one summary line to `consolidation-summary.log`, preserves at
most 10 error bodies (0600) and exits 0 ok / 1 unreachable / 2 POST or non-JSON failure. It
reads `AMEM_URL` (default `http://127.0.0.1:7420`), `AMEM_STATE_DIR`, `AMEM_CONSOLIDATE_KEEP`,
`AMEM_CONSOLIDATE_ERROR_KEEP` and the bearer token (`AGENT_MEMORY_TOKEN`,
`AGENT_MEMORY_BEARER_TOKEN`, or `~/.config/amem/bearer.env`). `amem metrics --append` is the
other scheduled subcommand; `amem entity-graph`, `amem graph`, `amem index` are the
operator CLIs. See `docs/ops/INSTALL-AND-SYSTEMD.md` for the timers.

`amem job canary` is the binary-side live check (health identity + graph serving, graph-context with real
entities, graph-lane, graph topics; exit 1 with RED rows on any failure; env `AMEM_URL`, `AMEM_TOPIC`,
`AGENT_MEMORY_TOKEN`).

`amem job consolidate-health [--baseline]` watches the last summary line: absolute failed-pass/provider-down
conditions and a > 3x move against `consolidate-health-baseline.env`; exit 0 healthy/baseline, 1 ALERT,
2 could not evaluate. `deploy/consolidate-health.sh` is archived.

`amem job no-loss-gate` is the reachability gate over a COPY of the store (agent-memory.redb + fulltext/
+ llm-config.json): stale-store guard (minimum redb size), probe every item through real retrieval, fail
when `unreachable_rate` OR the knowledge-only rate (`knowledge_rate`, excluding `workspace/activity/*` telemetry) exceeds `threshold` (env `AMEM_GATE_THRESHOLD` 0.17, `AMEM_GATE_K` 10, `AMEM_GATE_TERMS` 2,
`AMEM_GATE_MIN_REDB_SIZE`); exit 0 pass · 1 regression · 2 setup error · 3 probe error.

`amem job backup [--verify]` writes a generation (`amem-<ts>`, `amem-weekly-<ts>` on Sundays) with
`agent-memory.redb`, `fulltext/`, `llm-config.json` (0600) and `MANIFEST.sha256` (sha256 of every file +
live_items/build_id from health), keeps 7 daily + 4 weekly generations, `--list` shows them and
`--verify` / `--verify-only <gen>` restores into a scratch dir, serves on a spare port and compares
live_items; exit 0/1/2/3.

### Surfaces

REST (port 7420): `GET /v1/health`, `POST /v1/memory/:topic/insights`,
`POST /v1/memory/:topic/upsert`, `GET /v1/memory/:topic/search`, `GET /v1/memory/:topic/items/*key`
(+ `DELETE`), `GET /v1/memory/:topic/tag/:tag`, `GET /v1/memory/:topic/catalog`,
`GET /v1/memory/:topic/related`, `GET /v1/memory/:topic/graph-lane`, `POST /v1/memory/consolidate`,
`GET /v1/graph/{stats,topics,path,node/:name}`, `POST /v1/code/:repo/facts`,
`GET /v1/code/:repo`, `GET /v1/code/:repo/files`; MCP at `/mcp` (streamable HTTP, stateless).

Detailed install/operate instructions: [`docs/ops/USING-AMEM.md`](docs/ops/USING-AMEM.md) and
[`docs/ops/SINGLE-PROCESS-TOPOLOGY.md`](docs/ops/SINGLE-PROCESS-TOPOLOGY.md).

## Documentation map

Start at [`docs/INDEX.md`](docs/INDEX.md) — the exhaustive catalogue of every document in `docs/`
and `specs/`, with its status (current, register, review, historical).

- Architecture: [`ARCHITECTURE.md`](ARCHITECTURE.md)
- Current state / next steps: [`HANDOFF.md`](HANDOFF.md)
- Production-readiness analysis: [`docs/ops/PRODUCTION-READINESS-2026-12-16.md`](docs/ops/PRODUCTION-READINESS-2026-12-16.md)
- Gate and xtask: [`docs/ops/XTASK-AND-GATE.md`](docs/ops/XTASK-AND-GATE.md)
- Install / systemd / timers: [`docs/ops/INSTALL-AND-SYSTEMD.md`](docs/ops/INSTALL-AND-SYSTEMD.md)
- Hooks (search and insert): [`docs/ops/HOOKS.md`](docs/ops/HOOKS.md) · MCP: [`docs/ops/MCP.md`](docs/ops/MCP.md)
- CI/CD: [`docs/ops/CI-CD.md`](docs/ops/CI-CD.md)
- Open-work register: [`docs/ops/QUEUE-MASTER.md`](docs/ops/QUEUE-MASTER.md)
- Implementation history: [`PLAN.md`](PLAN.md) (historical log)

Crate READMEs: [`crates/core/README.md`](crates/core/README.md),
[`crates/codeidx/README.md`](crates/codeidx/README.md),
[`crates/mcp/README.md`](crates/mcp/README.md),
[`crates/server/README.md`](crates/server/README.md), [`xtask/README.md`](xtask/README.md).

## Status

The service is deployed and serving a real workload (≈43 500 live items) with the gate green.
It is **robust for single-node local use**; it is not yet "production ready" in the strict
sense: the remaining blockers (lost-update window during consolidation, entity-extraction
freshness, HNSW rebuild determinism, memory footprint of the concept graph) and their closure
criteria are recorded in
[`docs/ops/PRODUCTION-READINESS-2026-12-16.md`](docs/ops/PRODUCTION-READINESS-2026-12-16.md).

## License

MIT — see [`LICENSE`](LICENSE).
