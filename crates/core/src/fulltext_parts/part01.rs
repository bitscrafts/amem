// Pre-existing skeleton issues suppressed pending later-stage clean-up:
// - `schema` field is retained for future use in Stage 3 search implementation.
// - `unused_mut`: the writer lock guard does not need mut, cosmetic fix only.
// - `collapsible_if`: pre-existing style in the search result extraction loop.

use std::path::Path;

use crate::error::Result;

/// Wraps a `tantivy::Index` with a fixed schema:
///
/// - `key` — stored + indexed as a raw (untokenized) string field, so
///   search results can be mapped back to [`crate::types::MemoryItem`]
///   keys without a separate lookup.
/// - `content` — indexed (tokenized, BM25-scored) but not stored (the
///   authoritative content lives in `store::schema::ITEMS`; tantivy is
///   purely a search index here, not a second source of truth).
/// - `key_terms` — indexed but not stored, holding an item's IDENTITY terms:
///   its key segments and its tags. Added by C53 fix (a) and extended by fix
///   (c); see [`FulltextIndex::identity_terms_text`].
///
/// Version of the index CONTENTS (not the schema).
///
/// Bump this whenever what gets WRITTEN into the index changes. Schema changes
/// are caught by the field check, but a change to the indexed CONTENTS has no
/// schema signature — so without this marker it would silently never take
/// effect on an existing index.
///
/// History:
///   1  content only
///   2  + key segments (`key_terms` field added, C53 fix a)
///   3  + tags in `key_terms` (C53 fix c)
const INDEX_VERSION: u32 = 3;

/// File (inside the fulltext dir) recording which [`INDEX_VERSION`] built it.
const INDEX_VERSION_FILE: &str = "amem-index-version";

fn read_index_version(dir: &std::path::Path) -> Option<u32> {
    std::fs::read_to_string(dir.join(INDEX_VERSION_FILE))
        .ok()
        .and_then(|s| s.trim().parse().ok())
}

fn write_index_version(dir: &std::path::Path, v: u32) -> std::io::Result<()> {
    std::fs::write(dir.join(INDEX_VERSION_FILE), v.to_string())
}

pub struct FulltextIndex {
    /// The underlying tantivy index.
    index: tantivy::Index,
    /// Cached schema handle (field lookups by name are not free in
    /// tantivy; resolve once at construction and reuse).
    schema: tantivy::schema::Schema,
    /// Resolved `key` field handle — stored to avoid repeated name-based
    /// lookups at write/search time.
    key_field: tantivy::schema::Field,
    /// Resolved `content` field handle.
    content_field: tantivy::schema::Field,
    /// Resolved `key_terms` field handle — the KEY's tokens, indexed so an item
    /// is findable by its own name (register C53). `content` alone was searched,
    /// so a term existing only in the key was unreachable.
    key_terms_field: tantivy::schema::Field,
    /// True when this instance was opened over an index that predates
    /// `key_terms` and had to be recreated from scratch. The caller must
    /// repopulate it from `ITEMS`, which is the source of truth.
    reindex_required: bool,
    /// The fulltext directory (F06, Opus full-codebase review 2026-12-16): the version stamp is
    /// written here AFTER the repopulate commit, not before it.
    dir: std::path::PathBuf,
    /// A single long-lived `IndexWriter`, per tantivy's recommended usage
    /// pattern (one writer per index, reused across `index_item`/
    /// `remove_item` calls, committed explicitly via
    /// [`commit`][Self::commit]).
    writer: std::sync::Mutex<tantivy::IndexWriter>,
    /// A single long-lived, cached `IndexReader` with
    /// `ReloadPolicy::Manual`, explicitly reloaded inside
    /// [`commit`][Self::commit]. Building a fresh reader per query (the
    /// pre-Phase-3 behavior) re-opens every segment and spawns a reload
    /// watcher on each call; caching it makes `search` allocation-free on
    /// the reader path and makes post-commit visibility deterministic
    /// (Manual + explicit reload, no background delay).
    reader: tantivy::IndexReader,
    /// Number of `commit` calls performed on this instance (monotonic,
    /// process-local). Exposed via [`commit_count`][Self::commit_count]
    /// so integration tests can assert the write path batches commits
    /// instead of committing per document.
    commit_count: std::sync::atomic::AtomicUsize,
}
