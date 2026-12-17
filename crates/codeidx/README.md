# amem-codeidx

Rust code indexing for the agent-memory code graph (`code-index` feature): scans a repository,
extracts per-file facts (symbols, calls, imports, contains, case pairs) and returns updates the
store applies as `CODE_*` entities, `mentions` edges and `CodeFileState` rows.

## Depends on / must never depend on

- Depends on: parsing crates only (workspace dependencies) — no other workspace crate.
- Must never depend on: `agent-memory-core`, `agent-memory-mcp`, `agent-memory-server`
  (enforced by `cargo xtask deps-check`).

## Layout

`src/lib.rs` (facade) with parts under `src/lib_parts/partNN.rs`; the extractor version
(`EXTRACTOR_VERSION`) is part of every `CodeFileState`, so a parser fix reparses changed files.

## Test

```bash
cargo test -p amem-codeidx --all-features
```
