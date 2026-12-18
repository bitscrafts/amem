# amem — spec-38: 38-store-size-observable-compactable-and-bounded
#: depends=- status=ready block=-

- **Project**: `/projects/amem`
- **Title**: store size is observable, compactable and bounded (DEF-054)
- **Authored**: 2026-12-18, from the first unattended-night verification (cron db84b8ecc1f4) and the
  Opus context-quality review (`docs/ops/OPUS-REVIEW-context-quality-paper-2026-12-17.md`).

## Verified premises (2026-12-18)

- `agent-memory.redb` is **4 295 503 872 bytes (4.1 GB)** live and in the 2026-12-18 05:30 backup; the
  2026-12-17 05:30 backup was ~430 MB. `live_items` moved 43 935 → 42 736 during the hung night pass
  (spec-35). No compaction exists anywhere in the store layer (`grep -rn compact crates/core/src/store`
  is empty) although `redb 2.6.3` exposes `Database::compact(&mut self)`.
- `/v1/health` reports `store.live_items` only — nothing reports the redb file size, so a 10x growth in
  24 h was invisible until the backup size was read.

## Requirements

- **R1** `/v1/health` `store` gains `redb_bytes: u64` (file length of the open database file, read from
  metadata on each health call — no write lock needed) and `redb_bytes_per_item: f64`
  (`redb_bytes / live_items`, 0.0 when no live items). Existing fields unchanged.
- **R2** `RedbStore::compact(&mut self) -> Result<CompactOutcome>` calls `redb::Database::compact()`
  and returns `{before_bytes, after_bytes, compacted: bool}`. Exposed as `POST /v1/store/compact`
  (bearer-protected like every /v1 route; 200 with the outcome, 503 with text when the database handle
  cannot be borrowed mutably — never a panic) and as `amem job compact` (`--url`, token like other jobs;
  job prints `before_bytes= after_bytes= compacted=`; exit 0/1/2 like other jobs).
- **R3** `amem job backup` manifest gains `redb_bytes=` and `live_items=` already present stays; MANIFEST
  includes `redb_bytes` so a generation's growth is visible without du.
- **R4** Documentation: `docs/ops/INSTALL-AND-SYSTEMD.md` troubleshooting gains a "store size" line
  (`amem job compact` runbook after a large consolidation), and `docs/ops/OBSERVABILITY.md` names the
  health field.

## TDD Contract

| test (must fail before) | input | expected |
|---|---|---|
| `compact_shrinks_a_rewritten_store_and_reports_sizes` (`crates/core/tests/integration_store_compact.rs`) | tempdir store; write 100 items of 8 KB, rewrite each 10 times (same keys, new bodies), archive 50; record file size; `store.compact()` | `before_bytes > after_bytes`, `compacted == true`, items still readable after compact (count + one body intact) |
| `compact_on_a_tiny_store_is_a_noop_not_an_error` (control) | fresh store, 1 item | `Ok`, `after_bytes <= before_bytes`, no error |
| `health_reports_redb_bytes_and_per_item` (`crates/server/tests/health_identity/...` or existing health test file) | store with N items | health JSON has `store.redb_bytes > 0` and `redb_bytes_per_item == redb_bytes / live_items` |
| `job_compact_prints_before_and_after` (unit on pure formatting fn or job test with fake base URL) | fixed outcome struct | line contains `before_bytes=` and `after_bytes=` |

## Exit criteria

- [ ] `cargo test -p agent-memory-core --test integration_store_compact 2>&1 | grep -q 'test result: ok. 2 passed'`
- [ ] `grep -n 'redb_bytes' crates/server/src/routes/health.rs | grep -q 'redb_bytes'`
- [ ] `cargo test -p agent-memory-server --lib job::backup 2>&1 | grep -q 'redb_bytes'`
- [ ] `cargo xtask gate` rc 0

## Guardrails

- Do NOT run `compact` automatically inside health/backup/consolidate; it is an explicit operator job
  (it rewrites the file and costs I/O).
- Do NOT delete store files or recreate the database; compact is redb's own in-place rewrite.
- Files <=450 lines; put the server route handler in `crates/server/src/routes/store.rs` (new) registered
  under the protected router (not next to health).

## Files to Modify

- `crates/core/src/store/redb_store_parts/*` (compact access to the Database handle; `CompactOutcome`)
- `crates/server/src/routes/health.rs` (`store.redb_bytes`, `redb_bytes_per_item`)
- `crates/server/src/routes/store.rs` (new route) + `crates/server/src/routes/mod.rs` (register)
- `crates/server/src/job/{mod,compact}.rs` + `crates/server/src/main.rs` dispatch
- `crates/server/src/job/backup.rs` (manifest `redb_bytes`)
- `crates/core/tests/integration_store_compact.rs` (new)
- `docs/ops/INSTALL-AND-SYSTEMD.md`, `docs/ops/OBSERVABILITY.md`
