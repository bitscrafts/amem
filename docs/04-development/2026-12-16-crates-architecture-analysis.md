# Crates-folder architecture analysis (2026-12-16)

> **Status: current analysis (2026-12-16).** Describes the crates folder and its proposed target; proposals are tracked as ARCH-001/ARCH-002 in `docs/ops/QUEUE-MASTER.md`.

Scope: every crate under `crates/` plus `xtask/` at commit `14bbb99` (after the 450-line
compliance pass). Numbers are counted from the tree (`wc -l` over `*.rs`, `pub fn` count on
`src/`, `#[cfg(feature` attributes). This is an analysis and a set of proposals; nothing here is
a defect list — the defects live in `docs/ops/QUEUE-MASTER.md`.

## 1. Snapshot

| crate | dir | files | total lines | src lines | test lines | `pub fn` (src) | `#[cfg(feature…]` |
|---|---|---|---|---|---|---|---|
| `agent-memory-core` | `crates/core` | 212 | 47 064 | 27 036 | 16 259 | 332 | 95 |
| `amem-codeidx` | `crates/codeidx` | 4 | 797 | 797 | 0 (9 inline `#[test]`) | 11 | 0 |
| `agent-memory-mcp` | `crates/mcp` | 13 | 3 466 | 1 933 | 1 533 | 24 | 13 |
| `agent-memory-server` | `crates/server` | 56 | 10 864 | 6 280 | 4 449 | 48 | 24 |
| `xtask` (standalone, `publish = false`) | `xtask` | 11 | 3 374 | — | — | — | — |

Dependency graph (only workspace edges; enforced by `cargo xtask deps-check`):

```
amem-codeidx            (leaf: parsing/extraction; no workspace deps)
     ^
agent-memory-core  ----+  (optional dep, feature code-index)
     ^            ^
agent-memory-mcp  agent-memory-server
     ^                  ^
     +------------------+   (server depends on core + mcp)

xtask                   (standalone, excluded from the workspace; syn for AST dead-code audit)
```

No cycles; one binary target (`amem`, server). `xtask` is deliberately outside the workspace so
`cargo metadata` stays at a single binary (rule R10).

## 2. What each crate owns, and where the boundaries leak

### `agent-memory-core` (27 036 src lines) is four subsystems in one crate

| subsystem | modules (src lines) | share |
|---|---|---|
| Store + retrieval engine | `store/` 2 371, `vector/` 1 313, `fulltext` 489, `search` 432 (+parts), `memory` 3 157, `types` 549, `quantize` 299, `embedder` 229, `config` 132, `error` 221 | ≈ 10.2 k L (38 %) |
| Lifecycle logic | `consolidate` 2 378, `llm/` 1 945, `maintenance` 648, `condense` 524, `synthesis` 438, `conflict` 380 | ≈ 6.3 k L (23 %) |
| Graph subsystem | `graph` 621 + `graph_parts` 1 201, `graph_retrieval` 1 075 + parts 770, `graph_lane` 647 + `graph_lane_paired` 1 045, `code_index` 1 032, `entity_graph` 558 + `_io` 424, `entity_graph_nav` 615, `entity_reader` 562, `entity_snapshot` 216, small root files | ≈ 9.2 k L (34 %) |
| Research / eval harness | `eval` 474, `grade_gate` 485, `client` 519 | ≈ 1.5 k L (5 %) |

49 of the 212 source files reference graph/entity/code types; graph tables (`entity`, `relation`,
`entity_by_item`, `relation_by_entity`, `code_files`) live in `store/schema.rs` with the rest of
the schema. The `entity-graph` and `code-index` features are **off by default in core** and on by
default in the server, so the default core build compiles none of the 9.2 k graph lines while the
deployed binary compiles all of them.

`memory.rs` (3 157 lines across parts) is the facade that ties storage, retrieval, graph indexing,
consolidation and maintenance together, and defines `pub trait MemoryService` (the seam that both
transport crates consume).

### `amem-codeidx` (797 lines) — clean leaf, split responsibility

Pure Rust source extraction (symbols, calls, imports, contains, case pairs) with 9 inline unit
tests; no workspace dependencies, no feature gates. **But** the code-graph side that consumes
its output — cache/state (`CodeFileState`), `CODE_*` entity writes, `mentions` rebuild, digest — is
1 032 lines in `core/src/code_index*`, not in `amem-codeidx`. So "the code graph" is half in a
leaf crate and half in core, and `code-index` in core is what pulls `amem-codeidx` in.

### `agent-memory-mcp` (1 933 src lines) and `agent-memory-server` (6 280 src lines) — transport shells

Both consume `Arc<dyn MemoryService>` for memory operations, and both also reach **directly**
into concrete core modules for the graph/code/LLM surfaces:

- `server`: `entity_graph_nav` ×9, `graph_retrieval` ×7, `entity_graph` ×5, `maintenance` ×4,
  `code_index` ×3, `entity_reader` ×3, `synthesis`/`telemetry`/`embedder`/`store` ×1–3 each;
  routes = 15 files, 1 737 lines; the rest is CLI subcommands (`code_cli`, `entity_graph_cli`,
  `graph_cli`, `identity`), metrics, logging, auth, config.
- `mcp`: `graph_retrieval` ×8, `llm` ×5, `entity_graph_nav`, `code_index`, `config`; tools are
  grouped per feature (`core_tools`, `graph_tools`, `code_tools`) so the feature matrix compiles.

That direct reach is why the transport crates' features mirror core's (`mcp/code-index` pulls
`core/code-index` + `entity-graph`; server defaults `entity-graph`, `code-index`).

### `xtask`

Standalone, `publish = false`, 11 files / 3 374 lines; depends on `syn` to audit dead code by
AST. Holds the 13-task gate, the 450-line ratchet, dependency-DAG check, doc-drift (paths +
markdown links), falsification and anti-vacuity. Not part of the product.

## 3. Findings, ranked

| # | Finding | Evidence | Impact | Recommendation |
|---|---|---|---|---|
| A1 | **The graph subsystem is a third of core and is entangled with the store schema** | ≈9.2 k of 27 k src lines; 5 graph tables in `store/schema.rs`; 49 files touch graph types; 95 `cfg(feature)` attrs in core | the memory engine and the graph ship/compile/test together; feature matrix is combinatorial; graph cannot be versioned or replaced independently | **ARCH-001**: extract `agent-memory-graph` (see §4) |
| A2 | **Core carries measurement harnesses in the shipped library** | `eval` 474, `grade_gate` 485, `client` 519 lines are in the `lib.rs` module list | runtime crate carries CLI-eval and HTTP-client code that the server binary does not need at runtime (client is `client` feature) | **ARCH-002**: move `eval`/`grade_gate` to a dev/eval crate or feature-gate them off in the server build; verify no runtime caller first |
| A3 | **Code-graph responsibility split across two crates** | parser in `amem-codeidx` (797 L), state/graph/mentions in `core/code_index*` (1 032 L) | a change to the code graph usually edits two crates; ownership unclear | with ARCH-001 move `core/code_index*` into the graph crate; `amem-codeidx` stays a pure extractor leaf |
| A4 | **Transport crates bypass the `MemoryService` seam for graph/code** | server/mcp imports of `graph_retrieval`, `entity_graph_nav`, `code_index`, `llm` | MCP/REST behaviour depends on core module APIs rather than one service boundary; feature coupling | acceptable short-term; with the graph crate, transports depend on `agent-memory-graph` explicitly (the DAG documents it) |
| A5 | **Core facade (`memory.rs` 3 157 + `consolidate` 2 378 lines) is the change hotspot** | two modules ≈20 % of core src lines; every subsystem is called from them | high merge/change risk; the 450-line split already made it manageable but not smaller | continue extracting cohesive helpers (as done for `consolidate`), not a new crate yet |
| A6 | **Feature matrix checks are partial** | core has 4 features (`entity-graph`, `code-index`, `qdrant`, `fastembed-onnx`, `client`, `llm`), 9 combinations verified by hand once; the gate's `features` task checks the server default + route strings only | a combination can stop compiling without the gate noticing | add a matrix compile task to `xtask` (or extend `features`) once the graph crate lands, so the matrix is checked where features live |
| A7 (positive) | Dependency direction is a clean DAG; codeidx is a true leaf; transports are thin; xtask is isolated and publish-excluded | `deps-check` green; crate line counts above | the foundation is sound for a graph-crate extraction | keep `deps-check` allow-list in step with the target DAG |

## 4. Proposed target (ARCH-001)

```
amem-codeidx                     (leaf, pure extraction)
     ^
agent-memory-core                (store, vector, fulltext, search, memory facade, consolidation,
                                  llm, condense, synthesis, maintenance; GraphHooks/GraphStore trait)
     ^
agent-memory-graph               (graph.rs, graph_retrieval*, graph_lane*, entity_*,
                                  code_index*, graph tables schema/migrations)
     ^             ^
agent-memory-mcp  agent-memory-server        (server defaults graph features on)
```

Steps, each ending with the gate green and the 450-line rule satisfied:

1. Define the seams in core: a `GraphHooks` trait for the write/consolidation/maintenance call
   sites and a way for the graph crate to register its redb table definitions.
2. Create `crates/graph` (`agent-memory-graph`) depending on core (and optionally `amem-codeidx`),
   move the graph modules, graph tables, and the code-graph state/mentions; update
   `deps-check`'s allow-list (`core ← graph ← {mcp, server}`; `codeidx` leaf).
3. Move the graph tests with the code; keep the existing test names and landmarks (anti-vacuity).
4. Features: `entity-graph` / `code-index` become features of the graph crate; server defaults
   them on; core's feature attrs drop by the amount the graph moved (95 today).
5. Re-verify: `cargo xtask gate`, falsify, both crates' feature combinations, and the live canary.

Sequencing: after GitHub publication and after the production blockers in
`docs/ops/PRODUCTION-READINESS-2026-12-16.md` (DEF-032e, nightly consolidation, drain) — it is a
large mechanical refactor and must not share a window with behavioural changes.

## 5. Verdict

The crates folder is **coherent and acyclic**: one binary, thin transports over a service trait,
a true leaf parser crate, a standalone task runner, and an enforced 450-line rule. The
architectural debt is concentrated in `agent-memory-core` — it carries the graph subsystem
(≈34 % of its source), the lifecycle logic and the eval harness alongside the storage engine.
ARCH-001 (graph crate) is the single structural change worth doing; ARCH-002 (eval harness out of
the runtime library) is a cheap follow-up; everything else is maintenance under the existing gate.
