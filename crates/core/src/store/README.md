# store — Persistent Storage Layer

This module is the ACID-safe persistent backbone of `agent-memory-core`. All
durable state lives here: item records, scope/tag indices, the archive, and
vector blob tables.

## Module Contents

| File | Purpose |
|---|---|
| `mod.rs` | Module declaration, re-exports `RedbStore` |
| `schema.rs` | `redb` table and multimap-table definitions (the schema contract) |
| `redb_store.rs` | `RedbStore` — all CRUD and index-maintenance methods |

## Schema

All tables share a single `redb::Database` file (`agent-memory.redb`) inside
the configured `data_dir`. Every write that touches more than one table is
wrapped in a single `redb::WriteTransaction` so that records and their index
entries never diverge.

```
Table               Key type    Value type          Purpose
─────────────────── ─────────── ─────────────────── ──────────────────────────────
ITEMS               &str        &[u8] (bincode)     Primary records (MemoryItem)
ARCHIVE             &str        &[u8] (bincode)     Soft-deleted items (ArchiveEnvelope)
TOPIC_INDEX         &str        &str  (multimap)    topic  → [key]
GLOBAL_KEYS         &str        ()                  Global-scope item keys
SHARED_INDEX        &str        &str  (multimap)    topic  → [key] (Shared scope)
TAG_INDEX           &str        &str  (multimap)    tag    → [key]
VECTORS             &str        &[u8] (raw LE f32)  Persisted embeddings (startup rebuild)
PENDING_VECTORS     &str        &[u8] (bincode)     Pre-calibration raw embeddings
META                &str        &[u8] (bincode)     Singleton blobs (codebook, schema version)
```

## Vector Persistence Contract

The `VECTORS` table is what makes semantic search survive process restarts
(the HNSW graph itself is memory-only):

- **Encoding**: raw little-endian `f32` bytes, `4 * embedding_dim` bytes per
  row, no header (`encode_vector` / `decode_vector` in `redb_store.rs`).
  Chosen over `bincode` for the tightest fixed encoding with a trivial
  corruption check (length divisibility by 4).
- **Write**: `AgentMemory::store_insight` calls
  `RedbStore::store_item_with_vector(item, embedding)`, which writes the
  item record, all index maintenance, **and** the `VECTORS` row inside one
  `WriteTransaction` (Phase 3: one fsync per store instead of two, and the
  item and its vector can never diverge). `RedbStore::store_vector(key,
  embedding)` remains available for callers that need to (re)write a vector
  row on its own (e.g. consolidation re-embedding); it runs in its own
  write transaction.
- **Read (startup rebuild)**: `RedbStore::all_vectors` streams every row at
  `AgentMemory::new` time so the in-memory HNSW index can be rebuilt.
  Undecodable rows (length not a multiple of 4) and rows with an unexpected
  dimensionality are skipped with a `tracing::warn!` — startup never aborts
  because of a bad row.
- **Point read**: `RedbStore::stored_vector(key)` returns the decoded
  embedding for one key (`Ok(None)` for missing or corrupt rows).
- **Delete**: `archive_item` and `hard_delete_item` remove the key's
  `VECTORS` (and `PENDING_VECTORS`) row inside their atomic transaction, so
  the startup rebuild reflects deletions.

## Atomicity Contract

`RedbStore::store_item`, `RedbStore::store_item_with_vector`, and
`RedbStore::archive_item` always open **one** `WriteTransaction` that covers
every table they touch. This means:

- A record in `ITEMS` always has matching entries in every applicable index.
- An archived item is atomically removed from `ITEMS`+indices and inserted
  into `ARCHIVE` — there is no window where it is absent from both.
- An overwrite first removes stale index entries (read from the existing
  `ITEMS` value inside the same transaction) before inserting new ones.

## Design Notes

- `redb` is a synchronous, embedded database. All `RedbStore` methods are
  synchronous. The async `AgentMemory` facade wraps calls in
  `tokio::task::block_in_place` to avoid blocking the executor.
- `redb::Database` is `Send + Sync`, so `RedbStore` is safe to share across
  threads (with the multi-thread Tokio runtime).
- Vector *search* is delegated to the active `VectorBackend`; `RedbStore`
  only persists the raw embedding bytes (`VECTORS` — see "Vector
  Persistence Contract" above) so the embedded index can be rebuilt at
  startup. It never performs similarity math itself.

## Conditional delete (spec-08)

`RedbStore::hard_delete_archived_unless_live` is the conditional counterpart
to the unconditional `hard_delete_item` above — and, after spec-08, the only
one with a production caller (`AgentMemory::run_eviction`). It checks `ITEMS`
for the key and, only if absent, removes the `ARCHIVE`/`VECTORS`/
`PENDING_VECTORS` rows, **inside one write transaction**: because `redb` is
single-writer, that single transaction serializes the check against any
concurrent `store_item`/`store_item_with_vector` transaction, so there is no
window in which the key could become live between the check and the delete.
The caller (`FulltextIndex::remove_item_if`) runs this conditional delete
*while holding the fulltext writer lock* — see that method's doc comment in
`fulltext.rs` for the full lock-order argument (fulltext writer -> redb write
txn) and why the reverse ordering can never occur.

## Staged Implementation

| Stage | What is added |
|---|---|
| 1 (current) | `open`, `store_item`, `get_item`, `archive_item`, `hard_delete_item`, `list_by_topic`, `list_by_tag`, `list_global`, `list_archived_older_than` |
| 2 | Vector blob read/write helpers for `HnswBackend` quantization |
| 5 | `META` table helpers for `QuantizationCodebook` serialization |
