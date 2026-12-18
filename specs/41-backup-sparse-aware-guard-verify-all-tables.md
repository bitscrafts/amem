# amem — spec-41: backup is sparse-aware, refuses when space is short, and verifies every table (DEF-058)

#: depends=spec-38 status=ready block=-

- **Project**: `/projects/amem`
- **Authored**: 2026-12-18, from the Opus production-readiness review (2026-12-18) item N3 / B4 and the
  DEF-054b table measurement.
- **Rules applied**: everything through traits (operator 2026-12-18: malleable, adaptive, modular);
  refactor/ops are capabilities of the binary, lossless (dry-run/gates/nothing deleted).

## Verified premises (2026-12-18)

- `amem job backup` copies the store with `std::fs::copy` (`crates/server/src/job/backup.rs:275-277`):
  a sparse source (live file 4,295,503,872 B apparent, 2,108,665,088 B allocated = `allocated_pages`
  513,053 × 4096; `du` 2.3 GB) is written out at full apparent size (4.1 GB generation).
- No free-space check exists before the copy; no per-table verification exists: `--verify` restores
  to a scratch dir and compares `live_items` only (`backup.rs:120-250`).
- `no_loss_gate` makes its own scratch copy with `std::fs::copy` (`no_loss_gate.rs:146,214,247`).
- Backups: 7 daily + 4 weekly, `/podman` 94-95 % full (~37-40 GB free after the 3.8 GB September
  archive move of 2026-12-18), volume shared with `/projects` builds.
- redb table set (schema.rs): plain `items`, `vectors`, `pending_vectors`, `archive`,
  `archive_versions`, `global_keys` (&str -> ()), `meta`, `usage`, `entity`, `relation`,
  `code_files`; multimap `topic_index`, `shared_index`, `tag_index`, `entity_by_item`,
  `relation_by_entity`. `list_tables`/`list_multimap_tables` enumerate them without a hardcoded list.

## Requirements

- **R1 — traits (the seam).** New module `crates/server/src/job/backup_io.rs`:
  - `pub trait FileCopier { fn copy_sparse(&self, src: &Path, dst: &Path) -> std::io::Result<CopyReport>; }`
    with `CopyReport { apparent_bytes, written_bytes }`; real `StdSparseCopier` (1 MiB chunks; an
    all-zero chunk becomes a hole via `seek`+`set_len`; non-zero chunks written), tests use fakes.
  - `pub trait SpaceProbe { fn free_and_total(&self, dir: &Path) -> std::io::Result<(u64, u64)>; }`
    real `UnixStatvfsProbe` (statvfs via libc); fakes in tests.
  - `pub fn allocated_bytes(path: &Path) -> u64` (MetadataExt blocks × 512, 0 on error).
  - `pub fn space_guard(free_before: u64, total: u64, allocated: u64) -> Result<u64, String>`: required
    reserve = `max(3 * allocated, total / 10)`; after copy free would be `free_before - allocated`;
    `Err(reason)` when `< required`, `Ok(required)` otherwise. Pure, unit-tested.
- **R1b — deps struct.** `backup::run(args)` builds the real `Deps { space: UnixStatvfsProbe, copier:
  StdSparseCopier, digester: RedbTableDigester }` and delegates to `pub async fn run_with(args, &Deps)`;
  tests call `run_with` with a fake `SpaceProbe` (the host scratch/TMPDIR lives on a 95 %-full volume,
  so a real probe legitimately refuses there).
- **R2 — digest seam.** New core module `crates/core/src/store/table_digest.rs`:
  `pub trait TableDigester { fn digests(&self, path: &Path) -> Result<TableDigests, String>; }` with
  `RedbTableDigester`; `TableDigests = BTreeMap<String, TableDigest { rows: u64, sha256: String }>`;
  digest = sha256 over the ordered stream of `len(k) LE u64 | k | len(v) LE u64 | v` for every row
  (multimap: for each key in order, each value in order). Unknown table found by
  `list_tables`/`list_multimap_tables` that the digester does not know → `Err` naming it (never skip).
- **R3 — backup uses them.** `amem job backup`:
  - before copying: reads `allocated = allocated_bytes(store)`, `free_before/total` from
    `SpaceProbe` on the backup root; `space_guard` failure logs `REFUSE: backup needs free space: …`
    and exits 2 WITHOUT creating the generation (a pre-created empty dir is removed? no — check
    before `create_dir_all`).
  - copies `agent-memory.redb` with `FileCopier::copy_sparse`; manifest gains
    `redb_allocated_bytes=<n>`, `redb_copy_written_bytes=<n>` and one line per table
    `digest.<table>=<rows>:<sha256>` computed on the DESTINATION copy with `TableDigester`.
  - `--verify` / `--verify-only`: after the existing restore+serve `live_items` check, compute
    `TableDigester` on the restored file and compare every manifest `digest.<table>` line:
    missing table, extra manifest table or digest/rows mismatch → exit 3 with a line naming it.
- **R4 — no-loss scratch copy.** `no_loss_gate.rs` copies the store with `FileCopier::copy_sparse`
  and applies `space_guard` on the scratch filesystem (exit 2 with `REFUSE:` on short space). Its
  copy of `llm-config.json` and `fulltext/` stay `std::fs::copy`.
- **R5 — falsifiability.** `space_guard` is exercised with a planted low free value (must refuse)
  and a near-miss at exactly the reserve (must pass); digest coverage is exercised with a table
  created behind the digester's back (must error naming it).

## TDD Contract

| test (must fail before) | input | expected |
|---|---|---|
| `sparse_copy_preserves_length_holes_and_bytes` (`backup_io` unit) | 3 MiB file: 1 MiB data, 2 MiB zeros via seek+set_len; `copy_sparse` | same `len()`; dest `blocks()*512 < len()` (hole kept); bytes identical; non-zero source control copied exactly |
| `space_guard_refuses_low_space_and_passes_at_the_reserve` | (free,total,alloc) cases | low → Err with required; exact reserve → Ok; 10 % rule wins when larger than 3×; 3× wins when larger |
| `table_digests_cover_every_table_and_detect_a_change` (`crates/core/tests/integration_table_digest.rs`) | RedbStore with 2 items + vector + tag; digest; sparse copy digest equal; then add 1 item → differs; control: same file twice equal | 16 table names present; copy equal; change detected; unknown table `zzz` → Err naming `zzz` |
| `backup_manifest_digest_lines_round_trip` (`backup_io` unit) | digests map → manifest lines → parsed map | equality; mismatch/missing/extra detection in `compare_digests` |

## Exit criteria

- [ ] `cargo test -p agent-memory-server --lib job::backup_io 2>&1 | grep -q 'test result: ok. 3 passed'`
- [ ] `cargo test -p agent-memory-core --test integration_table_digest 2>&1 | grep -q 'test result: ok. 1 passed'`
- [ ] `grep -q 'copy_sparse' crates/server/src/job/backup.rs && grep -q 'space_guard' crates/server/src/job/backup.rs && grep -q 'digest\\.' crates/server/src/job/backup.rs`
- [ ] `grep -q 'copy_sparse' crates/server/src/job/no_loss_gate.rs`
- [ ] `cargo test -p agent-memory-server --lib job::backup 2>&1 | grep -q 'test result: ok. 9 passed'` (includes the planted-low-space refusal)
- [ ] `cargo xtask gate` rc 0 on the committed tree

## Guardrails

- Do NOT weaken `--verify`'s existing checks; the digest check is additive.
- Do NOT delete or prune any generation in this spec (retention is operator-owned; `prune_generations`
  unchanged).
- Do NOT add a dependency other than `libc = "0.2"` (already in Cargo.lock transitively) for statvfs.
- No hardcoded paths (data dir / backup root stay args/env); traits injected (real in `run`, fakes in tests).
- Files ≤ 450 lines: new code lives in `backup_io.rs` / `table_digest.rs`; move small helpers out of
  `backup.rs` if it crosses the limit.

## Files to Modify

- `crates/server/src/job/backup_io.rs` (new: traits, sparse copier, statvfs probe, guard, digest manifest helpers)
- `crates/core/src/store/table_digest.rs` (new) + `crates/core/src/store/mod.rs` export
- `crates/server/src/job/backup.rs` (use copier/guard/digest; manifest lines; verify compare)
- `crates/server/src/job/no_loss_gate.rs` (sparse copy + guard)
- `crates/server/src/job/mod.rs` (`pub mod backup_io;`)
- `crates/server/Cargo.toml`, root `Cargo.toml` (libc workspace dep)
- `crates/core/tests/integration_table_digest.rs` (new)
- `HANDOFF.md`, `docs/ops/QUEUE-MASTER.md` (row DEF-058 -> fixed in tree)

## Live verification 2026-12-18 (deploy `0.1.0+bd6129b`)

- `amem job backup` on the host: `REFUSE: backup needs free space: free_before=31230783488
  allocated=2431303680 free_after=28799479808 required_reserve=67307495424 (max(3x allocated, 10% of
  673074954240))`, exit 2, no generation created — the guard measured the `/podman` volume (the
  backup root's symlink target) and refused because free space is below 10 % of the volume.
- `amem job backup --verify-only amem-20261217T053000Z`: `verify ok … (live_items=43585,
  manifest=43585, table_digests_matched=0)`, exit 0 — legacy manifest (no digest lines) restores,
  serves and compares 0 digests without failing.
- Consequence for the operator: while `/podman` stays below the required reserve, the nightly
  backup refuses (by design, fail-safe) and the 05:30 timer will exit 2 until the volume has
  ≥ 67.3 GB free (or the policy is changed by decision). Recorded in QUEUE-MASTER.

## Live verification 2 (after the cleanup, 2026-12-18T14:04Z)

- `amem job backup --verify` ran with the guard satisfied (176 GB free): `backup ok:
  amem-20261218T140400Z (4.0G apparent, items=43131, build=0.1.0+bd6129b)`; on disk the generation is
  **2.3 GB** (`du`) for a 4 295 503 872-byte apparent file — the sparse copy worked; manifest carries 16
  `digest.*` rows (`digest.items=43127:…`), `redb_allocated_bytes=2431303680`,
  `redb_copy_written_bytes=2428502016`; the oldest daily generation was pruned.
- The verify step FAILED: `VERIFY FAILED: restored live_items=43127 but manifest says 43131` — the copy
  was taken while the live service was writing, so the copied file is NOT a consistent snapshot (4 items
  written between the copy and the health probe). This is the open consistency item of DEF-058,
  demonstrated live; the fix is the in-process export under a redb read transaction (spec-42). The
  generation stays on disk (nothing deleted); verify exits 3 on mismatch.
