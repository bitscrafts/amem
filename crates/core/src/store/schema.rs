//! `redb` table definitions for `agent-memory-core`'s persistent state.
//!
//! Mirrors `PLAN.md`'s "redb Schema" table exactly. All keys are `&str`;
//! values are bincode-serialized blobs (`&[u8]`) except where a primitive
//! or unit type is a better fit (see `GLOBAL_KEYS`). `TOPIC_INDEX`,
//! `SHARED_INDEX`, and `TAG_INDEX` are multimaps (one key maps to many item
//! keys) — hence [`redb::MultimapTableDefinition`] rather than
//! [`redb::TableDefinition`].
//!
//! Every write across these tables for a single logical operation
//! (`store_insight` / `archive_item` / `hard_delete_item`) must happen
//! inside one `redb::WriteTransaction` — see the doc comment on
//! [`crate::store::redb_store::RedbStore::store_item`].

use redb::{MultimapTableDefinition, TableDefinition};

/// Primary record table: item key → bincode-serialized
/// [`crate::types::MemoryItem`].
pub const ITEMS: TableDefinition<&str, &[u8]> = TableDefinition::new("items");

/// Persisted embedding table (only populated when
/// [`crate::vector::hnsw_backend::HnswBackend`] is the active backend):
/// item key → raw little-endian `f32` bytes (`4 * embedding_dim` bytes, no
/// header — see `redb_store.rs`'s `encode_vector`/`decode_vector`).
///
/// Written by `RedbStore::store_vector` on every `store_insight`; read in
/// bulk by `RedbStore::all_vectors` at startup so `AgentMemory::new` can
/// rebuild the in-memory HNSW index (semantic search survives restarts).
/// Rows are removed by `archive_item` and `hard_delete_item` so the
/// rebuild reflects deletions. Unused when `QdrantBackend` is active —
/// Qdrant stores vectors itself.
pub const VECTORS: TableDefinition<&str, &[u8]> = TableDefinition::new("vectors");

/// Pre-calibration raw embedding buffer (`HnswBackend` only): item key →
/// bincode-serialized raw `Vec<f32>`, retained until
/// [`crate::quantize::QuantizationCodebook::fit`] has run against
/// `MemoryConfig::calibration_sample_size` samples, after which entries are
/// quantized into `VECTORS` and this table is drained.
pub const PENDING_VECTORS: TableDefinition<&str, &[u8]> = TableDefinition::new("pending_vectors");

/// Soft-deleted items awaiting hard deletion: item key → bincode-serialized
/// `{ item: MemoryItem, archived_at: DateTime<Utc> }` envelope. Populated
/// by `archive_item`; `consolidate()` promotes entries older than
/// `ConsolidateOptions::archive_grace_days` to `hard_delete_item`.
pub const ARCHIVE: TableDefinition<&str, &[u8]> = TableDefinition::new("archive");

/// Topic-scope lookup (multimap): topic name → item key. Populated for
/// every item whose `Metadata::scope` is `MemoryScope::Topic(_)` (using
/// that topic) — and also, per `PLAN.md`, indexed under `metadata.topic`
/// regardless of scope, so provenance lookups by origin topic always work.
pub const TOPIC_INDEX: MultimapTableDefinition<&str, &str> =
    MultimapTableDefinition::new("topic_index");

/// Global-scope set: item key → `()`. Presence of a key in this table
/// means the item's `Metadata::scope` is `MemoryScope::Global`.
///
/// TODO(verify): confirm `redb`'s `Value` trait is implemented for `()`
/// in the pinned `redb = "2"` version; if not, switch the value type to a
/// 0-length `&[u8]` sentinel instead.
pub const GLOBAL_KEYS: TableDefinition<&str, ()> = TableDefinition::new("global_keys");

/// Shared-scope lookup (multimap): topic name → item key, populated once
/// per topic listed in a `MemoryScope::Shared(topics)` item's topic list.
pub const SHARED_INDEX: MultimapTableDefinition<&str, &str> =
    MultimapTableDefinition::new("shared_index");

/// Tag lookup (multimap): tag string → item key. Backs
/// [`crate::memory::AgentMemory::retrieve_by_tag`] and
/// [`crate::store::redb_store::RedbStore::list_by_tag`].
pub const TAG_INDEX: MultimapTableDefinition<&str, &str> =
    MultimapTableDefinition::new("tag_index");

/// Miscellaneous fixed-key metadata blobs: schema version, the persisted
/// [`crate::quantize::QuantizationCodebook`] (`HnswBackend` only), and any
/// other crate-level singleton state. Keys are well-known string constants
/// (e.g. `"schema_version"`, `"quant_codebook"`) rather than item keys.
pub const META: TableDefinition<&str, &[u8]> = TableDefinition::new("meta");

/// spec-04: read-side usage records, keyed by item key.
///
/// Value is a bincode-serialised [`crate::types::UsageRecord`]. This lives in
/// its own table rather than as a field on `Metadata` because items are
/// bincode-serialised whole (`redb_store.rs`: `bincode::serialize(item)`), so a
/// new field on `Metadata` would make every existing row undeserialisable — a
/// full-store migration for a counter.
///
/// A row exists only for an item that has been read or surfaced at least once;
/// most items have no row. redb creates a missing table on first open, so this
/// needs no migration.
pub const USAGE: TableDefinition<&str, &[u8]> = TableDefinition::new("usage");
