# Spec 34 — The entity graph in memory, and a release deploy

**Status**: implemented 2026-12-15; gate + deploy pending when this file was written.
**Queue rows**: NEED-009 (snapshot), OPS-013 (release profile).
**Source**: `docs/ops/OPUS-REVIEW-graph-functional-2026-12-15.md` (Q7 #1, the single next action) and the
bench that corrected its premise (`entity_snapshot_bench`, 2026-12-15).

## Why

Every reader of the entity graph called `dump_entity_graph()` — a full redb scan of `ENTITY` and
`RELATION` with a bincode decode of every row — **on every request**. Measured on the live service
(debug build, 42 660 items, 8 627 entities, 14 335 relations): graph-context 0.89 s, graph-lane
0.76 s, node 0.22 s, against 0.031 s for search; the Hermes hook pays graph time on every LLM call.

A second measurement, on a COPY of the live store with the same code, changed the diagnosis:

| | debug (what was deployed) | release |
|---|---|---|
| `dump_entity_graph` | 193.8 ms | 19.5 ms |
| graph-context via dump | 504.9 ms | 39.8 ms |
| graph-context via snapshot | 349.9 ms | 28.2 ms |
| node_view (snapshot) | 0.38 ms | 0.13 ms |
| shortest_path (snapshot) | 2.22 ms | 0.57 ms |

So the dominant cost was the **debug build** (`scripts/deploy-amem.sh` built without `--release`;
284 MiB binary), and the dump scan was about half of the rest. Both are fixed here.

## Requirements

1. **R1 — one load.** `AgentMemory` decodes the entity graph once at boot into
   `EntityGraphSnapshot` (`crates/core/src/entity_snapshot.rs`), an immutable value with
   `by_name` and `by_item` lookups; `build_ms` is logged with the counts.
2. **R2 — every reader uses it.** `entity_graph_context`, `entity_graph_scope_counts`,
   `entity_graph_node`, `entity_graph_path`, `entity_graph_topics` and
   `graph_lane_retrieve_with` read the snapshot; no reader calls `dump_entity_graph()`
   (the CLI and the examples still do — they run offline on a copy).
3. **R3 — swap, never patch.** `reload_entity_graph()` builds a new snapshot from the store and
   swaps the `Arc` under a `RwLock`; a reader never sees a half-built graph and a test can prove
   the old snapshot stays until the reload.
4. **R4 — parity.** The answers must be identical to the dump: node view, topics, path and the
   rendered graph-context are compared against the pure functions over the dump.
5. **R5 — release deploy.** `scripts/deploy-amem.sh` builds `cargo build --release` and ships
   `$CARGO_TARGET_DIR/release/amem`; the profile change is recorded with the bench above.

## Exit criteria

- [ ] `cargo test -p agent-memory-server --test entity_snapshot_parity --features entity-graph,llm` → 3 passed.
- [ ] `cargo xtask gate` → OK (lint 0, fmt 0, tests green).
- [ ] `scripts/deploy-amem.sh` → DEPLOYED with the release binary; `health ok, graph serving, topics present`.
- [ ] The live curl loop: graph-context, graph-lane, search, node — recorded before (debug) and after (release).

## Guardrails

- No change to what the readers return; a parity test would catch it.
- `dump_entity_graph()` stays for the offline CLI and examples.
- A `replace_entity_graph` in another process is seen at the next service start (the service holds
  the store; a load is followed by a restart) or by `reload_entity_graph()` in-process.
