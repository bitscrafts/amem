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

/// Multi-version archive (Opus full codebase review 2026-12-16, F03c): every archived body that
/// would previously overwrite the single `ARCHIVE[key]` slot is kept here under
/// `"{key}@{archived_at_nanos}"`. `ARCHIVE` still holds the latest archive for `key`, so existing
/// readers work unchanged; a merge's pre-merge canonical body and a re-archive of the same key
/// both land here instead of being lost.
pub const ARCHIVE_VERSIONS: TableDefinition<&str, &[u8]> = TableDefinition::new("archive_versions");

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

// ---------------------------------------------------------------------------
// The entity graph (spec-12). A DERIVED VIEW OF ITEMS, exactly as the lexical
// concept graph is: every row traces back to at least one item key, and the
// whole thing can be rebuilt from `ITEMS` plus the LLM cache.
//
// These are SEPARATE tables from the lexical co-occurrence graph (which lives
// in memory and is behind `concept_graph_enabled`). The two never share state:
// the lexical graph knows which tokens travel together; this one knows what
// things ARE and how they relate. Independent flags, independent storage.
//
// Why separate tables rather than a field on `Metadata`: items are
// bincode-serialised whole, so adding a field would make every existing row
// undeserialisable. redb creates a missing table on first open, so this needs
// no migration and is safe to deploy with the feature off.
// ---------------------------------------------------------------------------

/// Canonical entity records: normalised entity key → bincode-serialised
/// [`crate::entity_graph::EntityRecord`] (name, type, merged description,
/// degree, and the item keys that mention it).
///
/// The key is NORMALISED (lowercased, whitespace-collapsed) so the same entity
/// mentioned by several items merges into ONE node instead of fragmenting into
/// near-duplicates — "AMEM", "amem" and "Agent-memory Service" collapse per the
/// merge rule in `entity_graph`.
pub const ENTITY: TableDefinition<&str, &[u8]> = TableDefinition::new("entity");

/// Typed, weighted relations between entities: derived edge id →
/// bincode-serialised [`crate::entity_graph::RelationRecord`]
/// (source, target, type, description, strength, evidence item keys).
pub const RELATION: TableDefinition<&str, &[u8]> = TableDefinition::new("relation");

/// Reverse index from an item key to every entity that item mentions, so a
/// retrieval hit can be expanded without scanning `ENTITY`. Multimap:
/// item key → normalised entity key.
pub const ENTITY_BY_ITEM: MultimapTableDefinition<&str, &str> =
    MultimapTableDefinition::new("entity_by_item");

/// Relation adjacency (multimap): normalised entity key → relation id. Backs
/// one-hop fan-out from a matched entity, which is what the reader needs and
/// what a full scan of `RELATION` would make needlessly expensive.
pub const RELATION_BY_ENTITY: MultimapTableDefinition<&str, &str> =
    MultimapTableDefinition::new("relation_by_entity");

/// One indexed source file of a codebase (spec-33): repo-relative path → bincode of
/// `crate::code_index::CodeFileState` (content hash + the extractor's facts). The hash is what makes
/// re-indexing cheap: a file whose bytes are unchanged is not parsed again.
pub const CODE_FILES: TableDefinition<&str, &[u8]> = TableDefinition::new("code_files");
