# amem — spec-51: the code graph in its own `code.redb`, opened alongside the main store (DEF-067 part B)

#: depends=spec-42,spec-45,spec-47 status=done block=-

- **Project**: `/projects/amem`
- **Authored**: 2026-12-18 (operator: two databases — one code-only, the service opens both).

## Verified premises (2026-12-18)

- `code_files`, code `CODE_FILE`/`CODE_SYMBOL` entities and their `contains`/`calls`/`imports`/
  `case_of` relations live in the MAIN redb (`entity`/`relation` shared with the corpus graph);
  `mentions` edges (corpus entity -> code symbol) are the bridge the memory graph lane reads.
- The service already builds ONE in-memory entity snapshot at boot (`dump_entity_graph`), and all
  code navigation (`code_symbols`/`code_callers`/`impact`) reads it.
- Live before split: 31 361 entities / 76 388 relations (code is the majority of relations).

## Requirements

- **R1 — the code store.** `store::code_store::CodeRedbStore` opens/creates `<data_dir>/code.redb`
  and materialises its own six tables (`entity`, `relation`, `entity_by_item`,
  `relation_by_entity`, `code_files`, `meta`). It implements the new trait
  `store::code_graph::CodeGraphStore` (`code_files_for_repo`, `code_repo_digest`,
  `set_code_repo_digest`, `apply_code_graph_delta` (ignores `delete_items`), `purge_code_repo`);
  `RedbStore` also implements it (legacy/tests). `meta` carries the `code_digest/*` keys.
- **R2 — the indexer sees only the seam.** `code_index::{index_repo, index_repo_with,
  apply_file_facts, apply_file_facts_digest, collect_updates_with}` take `&dyn CodeGraphStore`;
  the server's `AgentMemory` passes its code store, the CLI (`code_cli`) opens both stores and
  migrates first. The `mentions` bridge stays in the MAIN store (`replace_mentions`);
  `rebuild_mentions_split(main, code)` rebuilds it from the merged dumps.
- **R3 — one-time migration, verify before delete.** `store::code_migration::migrate_code_rows`
  snapshots the code-owned rows from the main store (raw bytes; `CODE_*` entities, non-mentions
  relations touching them, all `code_files`, `code_digest/*`), writes them into `code.redb`
  (idempotent by key), verifies byte-exact presence and counts, and ONLY THEN deletes them from
  the main store and writes the marker `meta:migration/code_split_v1`. A failed verification
  leaves the main store untouched. A crash between copy and delete is safe (rerun overwrites the
  same keys). Nothing else (corpus entities, `mentions` relations) moves.
- **R4 — service boot and reads.** `AgentMemory::new` opens `code.redb`, runs the migration, and
  builds the entity snapshot from main + code dumps (same numbers the single store gave);
  `reload_entity_graph` merges the same way. `code_files_index`, `code_purge`, `code_index_apply`
  use the code store. The code store owns no items table (`items_rows == 0` on its export).
- **R5 — export/backup covers both files.** `MemoryService::export_code_snapshot` (+ default
  `Unsupported`) and `POST /v1/store/export` gain `"store": "main"|"code"` (default main; unknown
  -> 400). The backup job exports BOTH stores into each generation (`code.redb`), the manifest
  gains `code_snapshot=service-export` and `code_digest.<table>=...` lines, the checksums include
  `code.redb`, and `--verify` restores `code.redb` into the probe dir and compares every
  `code_digest.*` line (`code_table_digests_matched=N`). The rebuild engine already accepts the
  code table subset for an offline `code.redb` rebuild.
- **R6 — tests.** core `integration_code_split` (2): migration copies byte-exact, leaves mentions
  in main, no entity/relation lost, second call no-op, main has no CODE_*/code_files/digest, code
  store files+digest intact; boot splits and serves ONE merged snapshot (`code_symbols` finds a
  symbol; `graph_stats` > 0; per-store exports show main without CODE_* entities and code.redb
  with the code rows; totals conserved). `job::backup` (9, updated: manifest carries
  `code_snapshot=service-export` + `code_digest.entity=0:`). `code_index` (20) unchanged.
- **R7 — live verification.** After deploy: boot log line `code graph split out of the main store
  into code.redb (spec-51)` with counts; `/v1/graph/stats` equals the pre-split totals; code impact
  route answers; `amem job backup --verify` passes with both digest sets (manifest
  `code_snapshot`, `code_table_digests_matched=16`) and the code digests show the moved rows
  (`code_digest.entity > 0`, main `digest.entity` smaller by that amount).

## Exit criteria

- [ ] `cargo test -p agent-memory-core --features code-index --test integration_code_split 2>&1 | grep -q 'test result: ok. 2 passed'`
- [ ] `cargo test -p agent-memory-server --lib job::backup 2>&1 | grep -q 'test result: ok. 9 passed'`
- [ ] live graph totals equal pre-split (31 361 / 76 388 at authoring) and `code.redb` export verified
- [ ] live `amem job backup --verify`: `code_table_digests_matched=16`, exit 0
- [ ] `cargo xtask gate` rc 0

## Guardrails

- Deletion from the main store happens only after a byte-exact read-back verification; an
  unreadable relation row stays in main (never delete unread).
- `mentions` relations and all corpus entities stay in the main store.
- Nothing is removed from disk: `code.redb` is a new file; the main redb is mutated row-wise.
- Code reads keep answering from ONE merged snapshot — no API behaviour change, same numbers.

## Files to Modify

- `crates/core/src/store/{code_graph.rs, code_store.rs, code_migration.rs,
  redb_store_parts/part08.rs, redb_store.rs, mod.rs}`,
  `crates/core/src/code_index_parts/{part01.rs, part02.rs}`,
  `crates/core/src/memory_parts/{part02.rs, part04.rs, part05.rs, part09.rs, part10.rs}`,
  `crates/core/src/memory.rs`, `crates/core/tests/integration_code_split.rs`,
  `crates/server/src/{routes/store.rs, code_cli.rs, job/{backup.rs, backup_io.rs,
  backup_snapshot.rs, backup_parts/verify.rs, backup_tests.rs}}`,
  `docs/ops/{MCP.md, QUEUE-MASTER.md}`, `HANDOFF.md`.

## Live verification 2026-12-18T19:06Z (deploy `0.1.0+f216404`)

- Boot migration ran on the live store: `code graph split out of the main store into code.redb
  (spec-51) entities=22734 relations=...`; the next line: `entity graph snapshot loaded at boot
  entities=31361 relations=76388 ms=77` — exactly the pre-split totals measured at 19:04Z
  (31 361 / 76 388). `code.redb` exists beside `agent-memory.redb` (258M apparent; the backup
  generation's on-disk `du` grew 481M -> 485M total because the exported redb is sparse).
- `/v1/graph/stats` after deploy: entities 31 361, relations 76 388, knowledge_items 1 890
  (identical); `GET /v1/code/pi-improved/impact?file=crates/pii-abi/src/cap.rs&depth=1` answers
  with `matched=4` from the merged snapshot.
- `amem job backup --verify`: `backup ok: amem-20261218T190649Z (798.0M, items=43703, build=
  0.1.0+f216404)`, `verify ok: restored and served (live_items=43703, manifest=43703,
  table_digests_matched=16, code_table_digests_matched=16)`, exit 0, 19 s.
- Manifest proves the split row-for-row: main `digest.entity=8627` + `code_digest.entity=22734` =
  31 361; main `digest.relation=15576` + `code_digest.relation=60812` = 76 388; main `digest.
  code_files=0` + `code_digest.code_files=1614`; `relation_by_entity` 31 152 + 121 624 = 2 x 76 388;
  `code_snapshot=service-export`.
