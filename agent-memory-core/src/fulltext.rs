//! [`FulltextIndex`]: `tantivy`-backed BM25 full-text search, one leg of
//! the hybrid retrieval fusion described in `PLAN.md`'s "Retrieval fusion"
//! row (BM25 + vector + graph-expanded vector, combined via
//! [`crate::search::reciprocal_rank_fusion`]).

// Pre-existing skeleton issues suppressed pending later-stage clean-up:
// - `schema` field is retained for future use in Stage 3 search implementation.
// - `result_large_err`: the crate-wide Error enum has a large variant; fixing
//   requires boxing in error.rs, deferred to a cross-cutting clean-up stage.
// - `unused_mut`: the writer lock guard does not need mut, cosmetic fix only.
// - `collapsible_if`: pre-existing style in the search result extraction loop.
#![allow(dead_code, clippy::result_large_err, unused_mut, clippy::collapsible_if)]

use std::path::Path;

use crate::error::Result;

/// Wraps a `tantivy::Index` with a fixed two-field schema:
///
/// - `key` — stored + indexed as a raw (untokenized) string field, so
///   search results can be mapped back to [`crate::types::MemoryItem`]
///   keys without a separate lookup.
/// - `content` — indexed (tokenized, BM25-scored) but not stored (the
///   authoritative content lives in `store::schema::ITEMS`; tantivy is
///   purely a search index here, not a second source of truth).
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

impl FulltextIndex {
    /// Open the tantivy index at `<path>/fulltext/`, creating it (and the
    /// `key`/`content` schema described on [`FulltextIndex`]) if it does
    /// not already exist.
    pub fn open_or_create(path: &Path) -> Result<Self> {
        use tantivy::schema::{Schema, STORED, STRING, TEXT};

        let fulltext_dir = path.join("fulltext");
        std::fs::create_dir_all(&fulltext_dir).map_err(|source| crate::error::Error::Io {
            path: fulltext_dir.clone(),
            source,
        })?;

        let meta_path = fulltext_dir.join("meta.json");
        let (index, key_field, content_field) = if meta_path.exists() {
            // Open an existing index and retrieve fields from the stored schema.
            let index = tantivy::Index::open_in_dir(&fulltext_dir)?;
            let schema = index.schema();
            let key_field = schema.get_field("key").map_err(|_| {
                tantivy::TantivyError::SchemaError("field 'key' not found".to_string())
            })?;
            let content_field = schema.get_field("content").map_err(|_| {
                tantivy::TantivyError::SchemaError("field 'content' not found".to_string())
            })?;
            (index, key_field, content_field)
        } else {
            // Create a new index with the two-field schema.
            let mut builder = Schema::builder();
            let key_field = builder.add_text_field("key", STRING | STORED);
            let content_field = builder.add_text_field("content", TEXT);
            let schema = builder.build();
            let index = tantivy::Index::create_in_dir(&fulltext_dir, schema)?;
            (index, key_field, content_field)
        };

        let schema = index.schema();
        // Single indexing thread, 15 MB writer heap. Memory items are
        // short (a few hundred bytes); one thread keeps commits cheap
        // (fewer per-thread segments to serialize + fsync per commit),
        // which matters because `index_item` contends with `commit` on
        // the writer lock — shorter commits mean shorter store_insight
        // stalls while the background batch task is committing.
        let writer = index.writer_with_num_threads(1, 15_000_000)?;

        // One cached reader for the lifetime of this index handle.
        // `ReloadPolicy::Manual`: `commit()` reloads it explicitly right
        // after each writer commit, giving deterministic read-after-commit
        // visibility (no background reload delay to race against in tests).
        let reader = index
            .reader_builder()
            .reload_policy(tantivy::ReloadPolicy::Manual)
            .try_into()?;

        Ok(Self {
            index,
            schema,
            key_field,
            content_field,
            writer: std::sync::Mutex::new(writer),
            reader,
            commit_count: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    /// Index (or re-index) `key`'s `content` for full-text search. Callers
    /// are responsible for calling [`remove_item`][Self::remove_item]
    /// first if `key` was previously indexed (tantivy does not
    /// upsert-by-field natively; the standard pattern is delete-then-add
    /// within the same writer transaction).
    pub fn index_item(&self, key: &str, content: &str) -> Result<()> {
        use tantivy::doc;
        use tantivy::Term;

        let mut writer = self.writer.lock().unwrap();
        // Idempotent delete of any prior entry for this key.
        let delete_term = Term::from_field_text(self.key_field, key);
        writer.delete_term(delete_term);
        // Add the new document.
        writer.add_document(doc!(
            self.key_field => key,
            self.content_field => content,
        ))?;
        Ok(())
    }

    /// Remove `key` from the full-text index, if present.
    pub fn remove_item(&self, key: &str) -> Result<()> {
        use tantivy::Term;
        let mut writer = self.writer.lock().unwrap();
        let term = Term::from_field_text(self.key_field, key);
        writer.delete_term(term);
        Ok(())
    }

    /// Run a BM25 query against the `content` field, returning up to `k`
    /// `(key, bm25_score)` pairs sorted by descending score.
    pub fn search(&self, query: &str, k: usize) -> Result<Vec<(String, f32)>> {
        use tantivy::collector::TopDocs;
        use tantivy::query::QueryParser;
        use tantivy::schema::Value;

        let searcher = self.reader.searcher();
        let qp = QueryParser::for_index(&self.index, vec![self.content_field]);
        let parsed = qp.parse_query(query)?;
        let top = searcher.search(&parsed, &TopDocs::with_limit(k))?;

        let mut results = Vec::with_capacity(top.len());
        for (score, addr) in top {
            let doc: tantivy::TantivyDocument = searcher.doc(addr)?;
            // Retrieve the stored `key` field value.
            if let Some(value) = doc.get_first(self.key_field) {
                if let Some(key_str) = value.as_str() {
                    results.push((key_str.to_string(), score));
                }
            }
        }
        Ok(results)
    }

    /// Commit buffered writes from [`index_item`][Self::index_item] /
    /// [`remove_item`][Self::remove_item] and reload the cached reader so
    /// they become visible to subsequent [`search`][Self::search] calls.
    ///
    /// **Cost/contract note (Phase 3)**: a tantivy commit serializes the
    /// in-memory segment and fsyncs it — this is the expensive, durable
    /// step and must **never** run per document. `AgentMemory` calls it
    /// from a background batching task (>= 64 pending docs or 500 ms,
    /// whichever first), from `flush()`, and on `Drop`. See
    /// `src/README.md` ("Write-path consistency contract").
    pub fn commit(&self) -> Result<()> {
        {
            let mut writer = self.writer.lock().unwrap();
            writer.commit()?;
        }
        // Manual reload policy: make the commit visible to the cached
        // reader before returning, so callers get deterministic
        // read-after-commit semantics.
        self.reader.reload()?;
        self.commit_count
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    /// Number of [`commit`][Self::commit] calls performed on this
    /// instance since it was opened (process-local, monotonic).
    ///
    /// Exists so tests can assert commit *batching* (e.g. storing 100
    /// items must cost <= 3 commits, not 100). Harmless to expose:
    /// it is a plain observability counter with no behavioral coupling.
    pub fn commit_count(&self) -> usize {
        self.commit_count.load(std::sync::atomic::Ordering::SeqCst)
    }
}
