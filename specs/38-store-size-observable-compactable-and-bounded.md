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
- **R2** `RedbStore::compact_file(&self) -> Result<CompactOutcome>` calls `redb::Database::compact()`
  (emptying the handle slot under the write lock, `Arc::try_unwrap`) and returns
  `{before_bytes, after_bytes, compacted: bool}` with the MEASURED sizes. Exposed as
  `POST /v1/store/compact` (bearer-protected; 200 with the outcome, 503 with text when the store is
  busy — never a panic) and as `amem job compact` (`--url`, token; prints
  `before_bytes= after_bytes= compacted=`; exit 0/1/2).
  **Correction after measurement (2026-12-18)**: redb 2.6.3 `compact()` returns `true` but does NOT
  shrink the file on this workload (300 of 400 large keys archive+hard-deleted: closed file 4.7 MB →
  8.9 MB; a second compact returns `false` without shrinking). The endpoint and job therefore report sizes
  truthfully and make NO reduction claim; reclaiming space is DEF-054b (store rebuild path). Do not
  run compact on production until DEF-054b exists.
- **R3** `amem job backup` manifest gains `redb_bytes=` and `live_items=` already present stays; MANIFEST
  includes `redb_bytes` so a generation's growth is visible without du.
- **R4** Documentation: `docs/ops/INSTALL-AND-SYSTEMD.md` troubleshooting gains a "store size" line
  (`amem job compact` runbook after a large consolidation), and `docs/ops/OBSERVABILITY.md` names the
  health field.

## TDD Contract

| test (must fail before) | input | expected |
|---|---|---|
| `compact_reports_before_and_after_and_keeps_every_item` (`crates/core/tests/integration_store_compact.rs`) | tempdir store; 400 items of 8 KB, archive+hard-delete the first 300; close, record the on-disk size, reopen; `store.compact_file()` | `before_bytes == before`, `after_bytes == store.file_len()`, `compacted == true`, 100 survivors readable, deleted keys gone (no shrink claim: measured 4.7 → 8.9 MB) |
| `compact_on_a_tiny_store_is_a_noop_not_an_error` (control) | fresh AgentMemory, 1 item | `Ok`, `after_bytes == store_redb_bytes()`, item readable |
| `health_reports_redb_bytes_and_per_item` (`crates/server/tests/health_identity/...` or existing health test file) | store with N items | health JSON has `store.redb_bytes > 0` and `redb_bytes_per_item == redb_bytes / live_items` |
| `job_compact_prints_before_and_after` (unit on pure formatting fn or job test with fake base URL) | fixed outcome struct | line contains `before_bytes=` and `after_bytes=` |

## Exit criteria

- [ ] `cargo test -p agent-memory-core --test integration_store_compact 2>&1 | grep -q 'test result: ok. 2 passed'`
- [ ] `grep -n 'redb_bytes' crates/server/src/routes/health.rs | grep -q 'redb_bytes'`
- [ ] `cargo test -p agent-memory-server --lib job::compact 2>&1 | grep -q 'test result: ok. 1 passed'`
- [ ] `grep -q 'redb_bytes=' crates/server/src/job/backup.rs && grep -q 'job::compact' crates/server/src/job/mod.rs`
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

## Recorded outcome (2026-12-18, commit landed this day)

R1/R2/R3/R4 landed. R2's original shrink expectation was refuted by direct measurement of
redb 2.6.3 before landing (probe and integration test: closed file 4.7 MB before → 8.9 MB after on 100-of-400;
repeat compact returns `false` without shrinking). The test and comments state the measured behaviour; space reclamation is
recorded as **DEF-054b** (rebuild the store into a fresh file from live items/vectors) in
`docs/ops/QUEUE-MASTER.md`. Do NOT run `POST /v1/store/compact` or `amem job compact` on the
production store until DEF-054b exists.
