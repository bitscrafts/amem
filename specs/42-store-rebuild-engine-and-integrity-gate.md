# amem — spec-42: offline store rebuild (copy every table, prove equality with an integrity gate)

#: depends=spec-41 status=ready block=-

- **Project**: `/projects/amem`
- **Authored**: 2026-12-18 from the production-readiness review §2.2 (DEF-054b, B5) and the
  operator's two-database question (a code-only redb opened alongside the main one).

## Verified premises (2026-12-18)

- `redb::Database::compact()` GROWS this store (measured spec-38: 4.7 MB -> 8.9 MB) so it cannot
  reclaim space; the live file is 4 295 503 872 B apparent / 2 430 000 000 B allocated, and six
  generations 12-12..12-17 were exactly 539 504 640 B before the code-graph indexing of 12-18.
- After spec-43 the graph is 30 951 entities / 75 557 relations (was 159 548 / 483 700).
- `redb`'s `ReadOnlyUntypedTable` exposes no public iterator in 2.6.3, so a generic table copy is
  done per known schema definition, guarded by `list_tables()`/`list_multimap_tables()`: an
  unknown table in the source is a hard ERROR naming it (never silently left out).
- `Database::open` takes redb's own file lock, so an offline rebuild refuses by construction while
  the service holds the store.

## Requirements

- **R1 — traits (operator rule 2026-12-18: modular, injectable seams).**
  - `trait StoreRefactoring { fn rebuild(&self, src: &Path, dst: &Path, gate: &dyn IntegrityGate)
    -> Result<RebuildReport, String>; }` with real `RedbRebuilder { batch_rows }` (default 10 000).
  - `trait IntegrityGate { fn check(&self, src: &Path, dst: &Path) -> Result<IntegrityReport,
    String>; }` with real `PerTableDigestGate` (spec-41 `TableDigester`): every table present on
    both sides, same row count and same sha256 over the ordered `k||v` stream; a mismatch is an
    error naming the differing tables.
- **R2 — enumerate, never assume.** The rebuild lists tables with `list_tables()` and
  `list_multimap_tables()`; a table that is not one of the schema definitions is an error naming
  it BEFORE the destination is created; lazily-absent known tables are skipped (not recreated
  empty).
- **R3 — batching.** Rows are copied in key order; the write transaction is committed every
  `batch_rows` rows (default 10 000) so a large `items`/`vectors` table never becomes one giant
  transaction.
- **R4 — CLI.** `amem store rebuild --src <abs file> --dst <abs new file> [--batch-rows N] [--json]`:
  requires `--src` to be an existing file, refuses an existing `--dst` (never clobbers) and
  `dst == src`; prints `tables= tables_rows= src_bytes= dst_bytes=` (or one JSON object); exits 2
  with the reason on any refusal (locked/open source, unknown table, gate mismatch).
- **R5 — tests.**
  - `integration_store_rebuild`: a seeded store (items, vectors, archive, meta, code_files, tag/
    topic indexes) rebuilt to a fresh file -> gate passes (digest equality for every table),
    destination opens as a `RedbStore` and returns the stored item; a near-miss with
    `batch_rows = 2` over 5 rows copies all 5 (batch boundary does not drop rows).
  - planted unknown table `zzz` -> error contains `zzz`, destination NOT created.
  - locked source (a live `RedbStore` open on it) -> error names the lock; destination not created.
  - falsified gate: tamper one row in the destination -> `PerTableDigestGate` fails naming `items`.
- **R6 — docs**: `docs/ops/MCP.md` documents the command; QUEUE DEF-054b updated; the cutover
  procedure (backup, stop, rebuild, `mv` old to `.pre-rebuild-<ts>`, `mv` new in, start, semantic
  gate: REST `live_items`, `/v1/graph/stats`, code file counts, `amem job canary`) recorded in
  HANDOFF as an operator step — the command never swaps files itself.
- **Out of scope (tracked)**: the consistent online backup (export under a read transaction) and
  the two-database split (`code.redb`) stay open as **DEF-058** / **DEF-067**; this spec delivers
  the rebuild engine and the pre-registered gate they will reuse.

## Exit criteria

- [ ] `cargo test -p agent-memory-core --test integration_store_rebuild 2>&1 | grep -q 'test result: ok. 4 passed'`
- [ ] `grep -q 'trait StoreRefactoring' crates/core/src/store/rebuild.rs && grep -q 'trait IntegrityGate' crates/core/src/store/rebuild.rs`
- [ ] `grep -q 'StoreAction' crates/server/src/config_parts/part01.rs && grep -q 'store rebuild' docs/ops/MCP.md`
- [ ] `cargo xtask gate` rc 0

## Guardrails

- Never delete or overwrite a store file: `--dst` must not exist; the swap is an operator `mv`.
- Never copy part of a table silently: any unknown table aborts before creating the destination.
- A gate mismatch exits nonzero and leaves the destination file for inspection (never swapped).
- No new dependency; no change to the schema or extractor.

## Files to Modify

- `crates/core/src/store/rebuild.rs` (new), `crates/core/src/store/mod.rs`,
  `crates/core/tests/integration_store_rebuild.rs` (new), `crates/server/src/store_cli.rs` (new),
  `crates/server/src/config_parts/part01.rs`, `crates/server/src/main.rs`, `crates/server/src/lib.rs`,
  `docs/ops/MCP.md`, `docs/ops/QUEUE-MASTER.md`, `HANDOFF.md`.
