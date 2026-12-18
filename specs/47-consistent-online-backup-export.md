# amem — spec-47: a consistent online backup — the service exports the snapshot, the job never copies a hot file

#: depends=spec-41,spec-42 status=done block=-

- **Project**: `/projects/amem`
- **Authored**: 2026-12-18 from DEF-058 after the live `--verify` failure
  (`restored live_items=43127 but manifest says 43131` — hot copy while the service wrote).

## Verified premises (2026-12-18)

- `job/backup.rs` copied the live `agent-memory.redb` with `fs::copy`/sparse copy while the
  service was writing; the 14:05 verify failed because 4 items were written between the copy and
  the health probe. The manifest's `live_items` came from `/v1/health` (a later moment).
- redb exposes read transactions that pin a point-in-time view across tables; the table copiers
  built for the offline rebuild (spec-42) can copy a database into a fresh file under one such
  transaction, inside the service process.

## Requirements

- **R1 — online snapshot in core.** `rebuild_export::export_snapshot(db, dst, batch)` copies every
  table of `db` into a fresh `dst` under ONE `ReadTransaction` (no per-table transactions), refuses
  an existing `dst`, validates the table set with the shared `validate_tables` (unknown table =
  error naming it), returns `ExportSummary { tables, total_rows, items_rows, dst_bytes }` where
  `items_rows` is the snapshot's own `items` count. Table copiers refactored to take `&ReadTransaction`;
  the offline rebuild shares them and also copies under one read transaction.
- **R2 — service surface.** `RedbStore::export_snapshot(&self, dst, batch)`; `MemoryService::
  export_snapshot` with a default `Unsupported` error and the `AgentMemory` implementation via
  `spawn_blocking`; `POST /v1/store/export` with `{"dst","batch_rows"?}` (bearer-protected) and a
  pure policy `export_dst_allowed(root, dst)`: dst absolute, parent canonicalised INSIDE the
  canonical root (`AMEM_EXPORT_DIR`, 503 when unset), dst must not exist. 400 policy, 503 store
  error.
- **R3 — backup uses it.** `backup_snapshot::SnapshotSource` trait (`HttpSnapshotSource` POSTs to
  the service, token resolved like the other jobs) injected through `Deps.snapshot`. The job
  refuses (exit 2) when the export fails — no silent fallback to a hot copy. Manifest gains
  `snapshot=service-export`; `live_items` is the SNAPSHOT's own items count (so `--verify` compares
  the restored count with the count inside the exported file, not with a later health probe);
  `redb_copy_written_bytes` is the exported file size. Space guard stays before the export.
- **R4 — tests.** core `integration_store_export` (1): export while the store is open with 3 items
  -> `items_rows=3`; 2 more writes after the export are NOT in the snapshot; the snapshot opens as a
  real store; a second export to the same dst is refused. `routes::store` policy test (absolute,
  outside root, existing dst, sibling-name near-miss). backup tests use a `LocalSnapshot` fake and
  assert `live_items=0` (empty seeded store) + `snapshot=service-export`.
- **R5 — live verification (after deploy).** `amem job backup --verify` on the host: generation
  written, VERIFY passes with `live_items` equal to the manifest, `snapshot=service-export` in the
  manifest, and the verified digests match every table. Result recorded in QUEUE/HANDOFF.

## Exit criteria

- [ ] `cargo test -p agent-memory-core --test integration_store_export 2>&1 | grep -q 'test result: ok. 1 passed'`
- [ ] `cargo test -p agent-memory-server --lib routes::store 2>&1 | grep -q 'test result: ok. 1 passed'`
- [ ] `cargo test -p agent-memory-server --lib job::backup 2>&1 | grep -q 'test result: ok. 9 passed'`
- [ ] live `amem job backup --verify` exits 0 with matching live_items and the journal line
- [ ] `cargo xtask gate` rc 0

## Guardrails

- Never weaken the verify comparison: the manifest count is the exported snapshot's own count —
  a mismatch still exits 3. No fallback hot copy.
- Export path policy refuses anything outside `AMEM_EXPORT_DIR`; nothing is overwritten.
- The fulltext directory is still copied alongside (derived index).

## Files to Modify

- `crates/core/src/store/{rebuild.rs, rebuild_export.rs, redb_store_parts/part05.rs}`,
  `crates/core/src/memory_parts/{part01.rs, part09.rs}`, `crates/core/tests/integration_store_export.rs`,
  `crates/server/src/routes/{store.rs, mod.rs}`, `crates/server/src/job/{backup.rs, backup_io.rs,
  backup_snapshot.rs, backup_tests.rs, mod.rs}`, host unit env `AMEM_EXPORT_DIR`,
  `docs/ops/{MCP.md, QUEUE-MASTER.md}`, `HANDOFF.md`.

## Live verification 2026-12-18T17:29Z (deploy `0.1.0+14e5f6e`)

- Host: `amem.service` drop-in `export-dir.conf` sets `AMEM_EXPORT_DIR=%h/.local/share/amem/backups`
  (the first attempt with `%h/.local/share/amem` was refused 400 because the backups dir is a
  symlink to `/podman/amem-backups/live` — the canonical parent was outside the canonical root;
  the narrower root is correct and the policy caught the mistake).
- `amem job backup --verify`: `backup ok: amem-20261218T172922Z (540.5M, items=43513,
  build=0.1.0+14e5f6e)` then `verify ok: restored and served (live_items=43513, manifest=43513,
  table_digests_matched=16)`, exit 0, 17 s total. The generation is 481 MB on disk / 539 504 640 B
  exported (vs the 3.2 GB bloated live file): the export is a compact, consistent snapshot, and
  the restored count matches the manifest because the manifest count IS the snapshot's own count.
- Manifest lines: `live_items=43513`, `redb_copy_written_bytes=539504640`,
  `snapshot=service-export`.
