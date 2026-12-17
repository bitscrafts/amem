> **Status: review (dated record).** Kept for provenance; it describes the state at its own date, not the current system — see `docs/INDEX.md` for the catalogue and `HANDOFF.md` for current state.

<!-- Filed 2026-12-16T02:22:48Z from an Opus plan-mode analysis run.
     Produced by: Claude Code + claude-opus-5-5, plan mode, READ-ONLY (no project writes).
     Repo HEAD at analysis time: d6e4e50 (tree: 11 changed paths)

     STATUS: NOT a spec and NOT a plan of record. Nothing in this document is authorised work.
     Every proposal needs its own pre-registered gate before implementation, and any idea previously
     closed by a measurement stays closed until a NEW measurement reopens it.

     Anything marked "asserted-from-memory" is NOT verified — treat it as a lead, not a fact. -->

# Re-review: amem entity/code graph closure pass (2026-12-15/16), NEED-004 + F4..F15

*Read-only. Repo `/projects/amem` at HEAD `dbe1dae`, clean tree. Live service `http://192.0.2.10:7420`. Measured 2026-12-16.*

## 0. Headline

- **The graph work is mostly real.** Snapshot latency is confirmed live: graph-context 6–10 ms, graph-lane 11–18 ms, search 5–8 ms. Repo scoping, no code items and case-sensitive identity are closed and tested.
- **Three items are wrong or partial in ways their own tests cannot see:**
  1. **F9-next** silently stopped resolving `Type::assoc()` and `Self::helper()` calls. Its near-miss test is vacuous.
  2. **The corpus loader** (`replace_entity_graph`) still wipes the whole code graph and every `mentions` edge. It also leaves `CODE_FILES` claiming ownership, so the next index skips the write.
  3. **The NEED-004 HNSW cache is deployed** (the brief says it is not), and it has never yet restored live. On the next restart it will bring back **dump-time vectors for every key enriched since the dump**. It also takes over the two *runtime* `rebuild()` callers (tombstone compaction and quantizer recalibration), which then stop doing their job.

## 1. Verdict per item

| # | item | verdict | the case its own test/criterion cannot see | sev | conf |
|---|---|---|---|---|---|
| 1 | F4 remote indexing | **CLOSED** | — `DefaultBodyLimit::max(64 MiB)` at `server/src/routes/mod.rs:201`. There is a round-trip test vs the local index. | — | high |
| 2a | F5 repo scope / F6 deletes / F7 no items | **CLOSED** | Tests: `two_repos_share_one_store…`, `deleting_a_file_removes…`, `no_item_is_written…`, `purge_removes_one_repo…` | — | high |
| 2b | F8 corpus isolation | **PARTIAL** | Isolation runs in one direction only. Readers filter to `related`, but the corpus **writer** `replace_entity_graph` runs `retain(|_,_| false)` on all of `ENTITY` and `RELATION` (`redb_store.rs:1436,1446`). That deletes every `CODE_*` entity and every contains/calls/imports/case_of/mentions edge. It also does not touch `CODE_FILES`, `ENTITY_BY_ITEM` or `RELATION_BY_ENTITY`. The next `amem index` with no file changed then takes `skipped_write` (`code_index.rs:~350`), so **the code graph stays gone until a file changes**. No test loads a corpus graph after a code index. | high | high (code read; the end-to-end consequence is inferred). Settle on a copy: index, `entity-graph load`, re-index, then count `CODE_*` entities. |
| 2c | concept graph default `false` | **CLOSED** | — | — | high |
| 3a | F9/F10 layered resolution, per-crate modules | **CLOSED** (F10 not re-audited in depth) | — | — | medium |
| 3b | **F9-next** method/free split | **WRONG for path calls** | `Expr::Call` records `method:false` from the last segment only (`codeidx/src/lib.rs:349-358`). Every fn in an `impl` is `kind "method"`, with or without `self` (`lib.rs:262-270`). The candidate filter is `is_method == call.method` (`code_index.rs:~565`). So `S::new()`, `Self::helper()` and `Type::from_x()` are searched **only among free fns**: never resolved, or resolved to an unrelated free `new` when exactly one exists. The near-miss test `a_method_call_does_not_resolve_to_a_free_function…` (`tests/code_index.rs:434-476`) is **vacuous**: the negative filter is `s.contains("::run")`, but `v.join()` sits in `go`. A wrong resolution would produce the very edge `go → util::join` that the positive assertion demands, and `S::new()` in the fixture is never asserted. Trait-impl methods do get `"method"` (no inherent/trait distinction). Trait default bodies are not visited. | high | high (code read). Settle: on demo-repo, count `calls` edges whose callee is `…::<Type>::<assoc>` before vs after `8a78523`, and add 5 `Type::new`/`Self::` callers to the recall sample. |
| 4 | F11 case-sensitive identity | **CLOSED** | `two_symbols_differing_only_by_case_are_two_entities`. I did not audit every reader call site for `graph_key` vs `normalise`. | — | medium |
| 5 | F15 reconciliation | **PARTIAL** | 0.770 and 0.918 reproduce from `/projects/_tmp/f15-callers-sample.json` and `f15-callers-f11.json` (27 symbols, 61 demo-repo callers, 47→56 hits). **0.934 has no artefact on disk.** The per-kind defs deltas and the "calls 6 783 → 5 983" figures have no log. There is no script, and "extra" is undefined in the doc. The denominator is demo-repo's *resolved* callers, so a call that both tools miss (e.g. `Type::new()`, see 3b) is invisible to this recall by construction. | medium | high |
| 6 | NEED-010 mentions | **PARTIAL** | Rebuilt only in `code_index_apply` (`memory.rs:~1470`). Not on the local `amem index` path (`code_cli.rs:90` → `index_repo`). Deleted by a corpus load (2b) and not rebuilt. After a local re-index that removes a symbol, its `mentions` edge dangles. The ≥3-char tail rule admits `new`, `run`, `get` and `len`: precision is unmeasured, though harmless to ranking because readers exclude `mentions`. | medium | high (code); precision unmeasured. Settle: count `mentions` edges and hand-judge 30. |
| 7 | NEED-012 snapshot + adjacency | **CLOSED** | Live today: graph-context 6.2–9.5 ms, graph-lane 11.3–17.9 ms (n=5 each) | — | high |
| 8 | OPS-011 `--base-url` | **CLOSED** (not exercised by me) | — | — | medium |
| 9 | DEF-021 module-qualified contains | **CLOSED** | `a_module_file_owns_its_symbols_and_no_phantom_container_exists` | — | high |
| 10 | DEF-022 extractor version | **CLOSED, one hole** | "A client whose version *differs* reparses every file". An **older** client also differs: it reparses everything and posts older-version facts, so the store silently **downgrades**. I found no refusal of `extractor < stored`. | medium | medium. Settle: POST facts with `extractor=1` to a copy and see whether they are accepted. |
| 11 | DEF-023 + OPS-018 | **CLOSED** | JSON plus two bincode fallbacks, an error otherwise, and a purge route. Test: `a_state_written_before_the_extractor_field_still_reads_back`. | — | high |
| 12 | OPS-012 canary | **CLOSED** | Live `0.1.0+dbe1dae` = HEAD, clean | — | high |
| 13 | OPS-017 write path | **PARTIAL** | Boot figures reproduce from `/projects/_tmp/amem-ops017/server.log`: listen 2.94 s, ready 7.77 s. The ledger 43.9/55.2 ms, upsert 9.5/10.9 ms and search 5.1 ms figures have **no script and no raw timings on disk** (n=30 is asserted only). **`HANDOFF.md:11-12` still says "search 0.3 ms"**, the figure the doc itself retracts as a 405. | low | high |
| 14 | **NEED-004 HNSW cache** | **NOT CLOSED** (§2) | The tests (`tests/hnsw_cache.rs`: 2) cover add/remove reconciliation and a mismatched cache. They do not cover a **changed vector under the same key**, a **second-generation restore**, or a **runtime `rebuild()`**. All three are broken. And live it has only ever *dumped*: the unit has been active since 01:57:55 with `NRestarts=0`, and the only cache log line is `graph dumped elapsed_ms=160`. | high | high |

Integration_persistence "relaxed" (`0a83a1a`, `c66cd5d`): the test now asserts only the result count and a 5 % band on the top fused score. A restart that returns a *different set* of items passes. NEED-004's stale-vector defect (N4-2) is exactly such a case, so this suite cannot catch it.

## 2. NEED-004 new-code review (`crates/core/src/vector/hnsw_backend.rs` @ `dbe1dae`)

| id | where | what | why it matters | sev | conf | fix |
|---|---|---|---|---|---|---|
| **N4-1** | `rebuild()` :578 → `try_restore` first (diff hunk at :597). Callers: boot (`memory.rs:530`, `:615`), **`maybe_rebuild`** (:802-869, called from `consolidate.rs:1927`), **quantizer recalibration** (`memory.rs:2306`) | Every `rebuild()` now restores the dump when one is valid, not only the boot rebuild | (a) **Tombstone compaction stops compacting.** `maybe_rebuild` passes the live set; the restore re-creates the dump's dead points as tombstones and re-adds post-boot items from *dequantized* vectors. The >20 % condition can then re-fire on every consolidation, re-dumping 82 MB and leaking an `HnswIo` each time (N4-5). (b) **Recalibration becomes a no-op on the graph**: fresh embeddings for all known keys only reach the side map, the graph keeps dump-time vectors, and `report.quantizer_recalibrated = true` is still reported. | high | high | Restore only on the boot path: a separate `restore_or_rebuild()` called from `memory.rs:530/615`. `rebuild()` stays a real rebuild. |
| **N4-2** | `try_restore` :286-300 | A dumped key that is still live keeps its **dumped id and dumped vector**. The `items` embedding is used only for the quantized side map. | **Stale vectors after every restart.** `upsert` → Enriched re-embeds under the **same key** (`memory.rs:1978-1983`: `store_item_with_vector` + `vector.insert(&item.key, …)`), and upsert is a hot route (OPS-017). Every item enriched since the last dump is searched by its *old* vector, while `get_embedding` returns the new one. The same mechanism lets a **different embedding model with the same dim** restore cleanly: the header pins only `dim` and construction parameters (:233-238). | high | high (mechanism). Rate unmeasured: count keys whose `VECTORS` row differs from the dumped point on a copy. | Store a 64-bit hash of each vector in `index.keys` (`id\tkey\thash`). On mismatch, tombstone the id and re-insert. A model change then shows up as "everything unknown" and forces a full rebuild. Add the model id to the header anyway. |
| **N4-3** | `save_cache` writes only `id_to_key` (:356-363), and the restore branch re-dumps (:613-621) | **Tombstones and `next_id` are not persisted.** After restore + re-dump, dead points stay in the graph but vanish from `index.keys`. On the next boot they are neither mapped nor in `deleted`. `next_id = max(listed id)+1` (:285-303) can **re-issue an id still held by a dead point** whenever the highest ids were removed. | A duplicate `d_id` in the graph means a dead vector answers for a new key (wrong results). Search's over-fetch (:554) counts only `deleted`, so invisible dead points cause under-delivery. Without real compaction (N4-1), dead points accumulate across boots. | medium-high | high | Persist `next_id=` and the tombstone ids in the header or body. Or (simpler) dump only after a real full rebuild, never after a restore. |
| **N4-4** | `save_cache` :335-372 | The commit is not atomic. `graph`/`data` are overwritten in place, then `index.keys` is written via tmp + rename, **with errors swallowed** (`if std::fs::write(..).is_ok()`, `let _ = rename`). | A crash, or ENOSPC, after `file_dump` and before the rename leaves **new graph + old keys**. The header is identical and the reconcile guards pass, so the result is a **silent wrong id→key mapping for the whole index** (the full-rebuild path assigns ids 0..n afresh). A crash *before or while* writing graph/data is safe: the file is missing or truncated, the load fails, and a full rebuild follows. | high (impact), low (likelihood) | high | Put a random generation token in both the dump basename (`index-<gen>`) and the `index.keys` header, and refuse a mismatch. Or check `keys + tombstones == hnsw point count` as a cheap necessary condition. Log and fail the cache on any write error. |
| N4-5 | `try_restore` :272 `Box::leak(Box::new(HnswIo::new(..)))` | One leak per successful restore | Bounded only if the restore runs once per process. With N4-1 it also runs on each runtime rebuild. The leaked `HnswIo` is small without mmap (data is copied). Acceptable after N4-1 is fixed. | low | medium | Fix N4-1 |
| N4-6 | `save_cache` comment :346 ("hnsw_rs refuses to overwrite") | Inaccurate: `hnswio.rs:152-156` sets `overwrite = !datamap`, so without mmap it **overwrites**. With mmap it writes to a **random `index-NNNN` basename** and returns that name, which `save_cache` discards (`Ok(_)`). | Today: harmless. If mmap reload is ever enabled: graph and keys diverge (the next boot falls back safely only because `index.hnsw.*` was removed) | low | high | Assert that the returned basename equals `"index"` |
| N4-7 | try_restore :280-282 sets `self.codebook` before `rebuild` swaps `inner` | For the restore window, concurrent inserts quantize with the new codebook into the old `Inner`, whose `quantization` is the old one | Transient `get_embedding` skew, repaired by the journal replay. Same pattern as the full path (:645). At boot the old inner is empty. | low | high | — |
| N4-8 | Restore branch :613-621 | Re-dumps while holding `inner.read()` | Writers block for the dump duration (160 ms measured for the full-path dump on live) | low | medium | Dump from a clone, or skip the re-dump (N4-3) |

**Checked and fine:**
- **Journal:** `begin_rebuild` runs before `try_restore` (:581). The swap happens before `take()`, so writes during the restore are replayed, the same discipline as the full path.
- **Codebook/dimension:** the codebook is fitted over all current items, the same as the full path, and `inner.quantization` swaps with it.
- **Capacity:** `hnsw_rs` treats `max_nb_elements` as a hint, so appending ≤1024 points to a loaded graph is allowed. Graph quality after sequential appends is unmeasured but bounded by the 1024 cap.
- **Crash between `remove_file` and the dump:** the next boot sees the graph missing, gets `Ok(None)` and does a full rebuild (safe).

**Untested cases the current two tests cannot see:**
1. A changed vector under the same key, then restore: search by the new vector must hit.
2. Restore → re-dump → restore after deleting the highest id: no id reuse and no under-delivery.
3. A `maybe_rebuild` with a valid cache: the tombstone count after it is 0.
4. A recalibration: the graph point for a key equals the new embedding.
5. Keys file stale vs graph: refused.

**Operational note:** the restore path will run for the first time live at the **next restart** of `amem.service`. Until N4-1 to N4-4 are fixed, the safe option is the operator's decision: either restart only after the fix ships, or move `~/.local/share/amem/data/rest/hnsw-cache/` aside (mv, not delete) before a restart, which forces the 5 s full rebuild.

## 3. Remaining work for "the graph fully functional" (ranked)

| rank | item | smallest first step | settling measurement |
|---|---|---|---|
| 1 | **NEED-004 corrections** (N4-1…N4-4). This is live and armed for the next restart. | Restrict restore to the boot path; add per-key vector hash and persisted `next_id`/tombstones; add a generation token; add the 5 missing tests | On a copy: enrich 50 items, restart, and check top-1 for each item's own vector = itself (today predicted < 50/50). Plus `maybe_rebuild` leaves 0 tombstones. |
| 2 | **Corpus load wipes the code graph** (2b) | Scope the two `retain` calls to `kind == related` and non-`CODE_*`; clear the multimaps consistently; then `replace_mentions` | Test: index → load corpus → code entity count unchanged, mentions rebuilt |
| 3 | **F9-next path-call regression** (3b) | Classify `A::b()` as associated when `A` is `Self` or a type (CamelCase, or a known struct/enum/trait symbol), and search methods filtered by that type. Replace the vacuous test with an assertion on `S::new()` and a caller *outside* `go`. | Recall on a sample extended with `Type::new`/`Self::` callers. Count `calls` edges into `…::Type::assoc` before and after. |
| 4 | **NEED-003 writer freshness** (~2.7 % coverage) | DEF-004 decision on the denominator (knowledge vs ledger rows), then a minimal idle-window drain of `pending_items` → extraction → merge with DEF-005 parity | Coverage = `Σ topics.items ÷ live_items`, read nightly. The hook p95 must not move. |
| 5 | **DEF-019/NEED-013 HNSW determinism** | Measure before fixing: overlap@10 between two full rebuilds and between HNSW and brute force on the 40k copy (50 queries) | If overlap@10 ≥ 0.95, document it and restore a set assertion in `integration_persistence`. If lower, raise `ef`/seed. A correct NEED-004 makes the boot graph identical across restarts, which helps here. |
| 6 | **Mentions completeness** (item 6) | Call `replace_mentions` from the local `index_repo` path and after the corpus load | Count `mentions` edges whose target entity is absent (should be 0) |
| 7 | **No stored-graph integrity check** | `amem graph check` / a status counter: relations whose `source` or `target` is not an `ENTITY` key, per kind | It reports 0 on live. Today nothing checks this: the only "dangling" counter is in the corpus *builder* (`entity_graph.rs:288`). |
| 8 | **DEF-022 downgrade** | Refuse facts with `extractor < stored max` | POST `extractor=1` to a copy |
| 9 | Records hygiene | Commit the F15 recall script plus the F9-next JSON, and the OPS-017 probe plus raw timings; fix `HANDOFF.md:11-12` | Re-run reproduces the quoted figures |

On the brief's Q4 (grep for dangling edges): `calls`, `imports`, `contains` and `case_of` are re-derived per repo from *all* stored facts on every apply (`finish_index` → `build_graph` over all facts, with an ownership diff). So a callee file that is deleted or changed does re-resolve the unchanged caller's edges, and no cross-repo edge exists. The open paths are `mentions` (rank 6) and the corpus loader (rank 2). The grep I would run is under rank 7: for each `RELATION` row, `graph_key(source)` and `graph_key(target)` must exist in `ENTITY`.

## 4. Premises in the brief and in the docs that are wrong

1. **"NEED-004 not yet deployed; deployed binary `0.1.0+ba9b510`"**: wrong. Live is `0.1.0+dbe1dae`, built 01:56:28Z, unit active since 01:57:55, and the cache was dumped at 01:58:03 (`hnsw-cache/` has graph 21.5 MB, data 62.9 MB, keys 2.4 MB with 40 400 ids). It is deployed but **has never restored**.
2. **"hnsw_rs 0.3.4's `file_dump` refuses to overwrite"** (brief item 14 and the code comment): wrong without mmap (`hnswio.rs:152-156`).
3. **"The header … invalidation"**: it pins neither the embedding model nor the vectors (N4-2).
4. **Recall 0.934 "measured"**: not reproducible from disk; only 0.770 and 0.918 have artefacts.
5. **`HANDOFF.md:11-12`** still quotes search 0.3 ms, which the OPS-017 doc retracts.
6. **"F8: corpus isolation"**: true for readers, false for the corpus writer (2b).
7. **"F9-next: extra edges 0"** is an honest figure, but it cannot see associated-fn calls, which are now unresolved rather than wrong (3b).
8. **Test counts are correct:** `code_index` 14, `entity_snapshot_parity` 5, `hnsw_cache` 2, `integration_persistence` 6. The 64 MiB body limit is confirmed. Live `live_items` is now 43 338.

## 5. What I could not check

- I did not run cargo, the gate, or any test. Every "test is vacuous / path is broken" claim comes from reading the code.
- I never had a copy of the store to settle the measurements named above.
- I did not audit F10 or F11 at every reader call site, and did not exercise OPS-011 live.
- The 2b consequence (`skipped_write` after a corpus load) is inferred from code, not reproduced.
- I did not verify that `HnswIo`'s default `ReloadOptions` has `datamap = false`. N4-5 and N4-6 assume it.
