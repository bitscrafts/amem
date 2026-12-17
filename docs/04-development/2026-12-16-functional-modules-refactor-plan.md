# Functional-module refactor plan — splitting `agent-memory-core` (2026-12-16)

> **Status: current plan (2026-12-16).** Proposal for the functional-module refactor (WP-7); not yet started. Tracked as ARCH-001/ARCH-002.

Companion to
[`2026-12-16-crates-architecture-analysis.md`](2026-12-16-crates-architecture-analysis.md)
(findings A1–A7) and `docs/ops/PRODUCTION-READY-ROADMAP-2026-12-16.md` (WP-7). Goal: turn the
one large crate into functional modules with explicit seams, without changing behaviour.

Invariants held at every step: one binary (`amem`); `cargo xtask gate` green; 450-line baseline
empty; `deps-check` allow-list updated in the same commit as any edge; tests (and their
anti-vacuity landmarks) move with the code they test; no mixed behavioural change in a move
commit.

## Target

```
amem-codeidx               leaf: Rust parsing/extraction (no workspace deps)
      ^
agent-memory-core          storage, vector, fulltext, search, memory facade, consolidation,
                           condense, synthesis, maintenance, telemetry, types
      ^  (GraphHooks / GraphStore seam declared in core)
agent-memory-graph         graph (concept), graph_retrieval*, graph_lane*, entity_*
                           (entity_graph, entity_reader, entity_snapshot, entity_graph_io,
                           entity_graph_nav), code_index*, graph redb tables + migrations
      ^                       ^
agent-memory-llm <-+          |
      ^            |          |
agent-memory-mcp   |   agent-memory-server     (defaults: graph + code-index on)
      ^            |          ^
      +------------+----------+            (transports may use core::MemoryService and
                                            graph/llm APIs explicitly)
```

`agent-memory-eval` (measurement harness: `grade_gate`, measurement part of `eval`) stays out of
the runtime library — dev-only crate or `eval` feature off in the server build.

## What moves, with sizes (from the crates analysis)

| Target crate | From `crates/core/src` | Lines (approx.) | Notes |
|---|---|---|---|
| `agent-memory-graph` | `graph*`, `graph_parts/`, `graph_retrieval*`, `graph_lane*`, `graph_lane_paired*`, `entity_graph*`, `entity_reader*`, `entity_snapshot`, `entity_graph_io`, `code_index*` | ≈ 9 175 | plus 5 redb table definitions (`entity`, `relation`, `entity_by_item`, `relation_by_entity`, `code_files`) out of `store/schema.rs`; `eval::{key_family, document_frequencies, rarest_terms}` move with the lanes that use them |
| `agent-memory-llm` | `llm/` (`ollama`, `validator`, enhancers, config) | ≈ 1 945 | seam already exists (`LlmApi`, `ConsolidationEnhancer`); isolates `reqwest` |
| `agent-memory-synthesis` (optional, later) | `condense*`, `synthesis*` | ≈ 1 390 | only if the dreaming path grows; else leave in core |
| `agent-memory-eval` or dev feature | `grade_gate*` (no runtime caller), measurement-only parts of `eval*` | ≈ 500–900 | `eval` helpers used by graph lanes move to graph, not here |
| stays in `agent-memory-core` | `store/`, `vector/`, `fulltext*`, `search*`, `memory*`, `consolidate*`, `maintenance*`, `conflict`, `types*`, `quantize`, `embedder`, `config`, `error`, `telemetry`, `client*` | ≈ 15 000 | core keeps the write path and the `MemoryService` trait |

## Seams to introduce (in core, before moving code)

1. **Graph hooks (write path / lifecycle).** Core currently calls graph operations inline:
   `index_item` / `remove_item` on the concept graph, entity-graph adjacency updates, code-index
   writes, consolidation removing adjacency (C44), maintenance drain. Define in core:
   ```rust
   pub trait GraphHooks: Send + Sync {
       fn index_item(&self, key: &str, content: &str, tags: &[String]);
       fn remove_item(&self, key: &str, content: &str, tags: &[String]);
       fn apply_code_graph_delta(&self, repo: &str, delta: CodeGraphDelta) -> Result<()>;
       // …
   }
   ```
   `AgentMemory` holds `Option<Arc<dyn GraphHooks>>` (None when the graph is off). The graph crate
   implements it; the server wires it in.
2. **Graph store/table registration.** The graph crate must create/own its redb tables. Options:
   either the graph crate opens its own redb database file next to the main store, or core exposes
   a `StoreTables` registration hook invoked once when the store opens. The second keeps one
   database file and one transaction domain; choose it if the write-path transaction boundary is
   to stay intact (preferred).
3. **Feature seam.** `agent-memory-core` keeps `entity-graph`/`code-index` feature names only as
   aliases (or drops them) once the graph crate exists; the server's default features become
   `["graph"]` (its own feature that enables `agent-memory-graph`), and `mcp`'s tools split keeps
   compiling in all combinations.

## Step sequence (each step = one commit, one gate run)

- **R-0 (prep).** Add the `GraphHooks` trait + `Option<Arc<dyn GraphHooks>>` in core with a no-op
  implementation for the current inline graph; no behaviour change. Add `deps-check` allow-list
  entry for the future `agent-memory-graph` edge.
- **R-1.** Move the graph tables out of `store/schema.rs` behind the registration hook, keeping
  the same table names and bytes. Test: open an existing store copy, read entities/relations.
- **R-2.** Create `crates/graph` (`agent-memory-graph`), move `graph*`, `entity*`, `code_index*`
  plus their tests (`tests/integration_entity_graph_surface` parts, `graph_*` tests, unit
  `*/tests/` folders). Core keeps re-exports until R-4 so callers compile unchanged.
- **R-3.** Move the graph write-path call sites onto `GraphHooks`; the server builds the graph and
  injects it. Verify the live canary (graph-context returns entities) and the concept-graph
  journal/replay tests.
- **R-4.** Update `mcp`/`server` imports to `agent_memory_graph::…`; drop core re-exports; drop
  the graph feature attrs from core (95 `#[cfg(feature…]` today). Update `deps-check` allow-list
  to `core ← graph ← {mcp, server}`.
- **R-5.** Extract `agent-memory-llm` (`llm/`), with core depending on it under the `llm`
  feature. Verify the payment-refusal test and consolidation validator tests.
- **R-6.** Move `grade_gate` (+ measurement-only `eval` parts) out of the runtime library
  (dev crate or non-default feature). Verify `dead-code` and the examples that use it.
- **R-7.** Optional `agent-memory-synthesis` (condense + synthesis) if still justified.
- **R-8.** Add a feature-matrix compile task to `xtask` so the combinations are checked where the
  features live, and update the anti-vacuity landmarks to include the moved test binaries.

## Risk register

| Risk | Mitigation |
|---|---|
| redb schema/tables moved → an existing store fails to open or bytes differ | move table *names* unchanged behind a registration hook; test on a copy of the live store before R-2 merges; keep a rollback branch |
| graph write path diverges during the trait migration (silent no-op when hooks are None) | the no-op path exists only in R-0; R-3 removes it; canary + graph-context/graph-lane tests must run green after every step |
| feature matrix breaks in a combination the gate does not compile | add the matrix task in R-8 (or earlier, before R-4) |
| 450-line limit: new crate files land from big `include!` parts | move the part files as-is (they are already ≤430 lines); new seam files are small |
| test landmarks in `xtask/src/test_task.rs` point at moved binaries | update the landmark strings in the same commit as the move (gate's anti-vacuity fails otherwise) |
| behavioural drift hidden in a "move" commit | move commits change only `use`/paths/re-exports; any behaviour change is its own commit with its own test |

## Acceptance for the whole refactor

- `cargo xtask gate` green after every step; `deps-check` shows the new DAG; baseline empty.
- `agent-memory-core` source drops from ≈27 k to ≈15 k lines; graph ≈9 k and llm ≈2 k live in
  their own crates; default server build unchanged in behaviour.
- Feature matrix compiles in the gate; the live canary stays green; no public behaviour change
  (search, graph-lane, consolidation counters identical on the same inputs).
