//! [`FulltextIndex`]: `tantivy`-backed BM25 full-text search, one leg of
//! the hybrid retrieval fusion described in `PLAN.md`'s "Retrieval fusion"
//! row (BM25 + vector + graph-expanded vector, combined via
//! [`crate::search::reciprocal_rank_fusion`]).

// Pre-existing skeleton issues suppressed pending later-stage clean-up:
// - `schema` field is retained for future use in Stage 3 search implementation.
// - `unused_mut`: the writer lock guard does not need mut, cosmetic fix only.
// - `collapsible_if`: pre-existing style in the search result extraction loop.
#![allow(dead_code, unused_mut, clippy::collapsible_if)]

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

impl FulltextIndex {
    /// Open the tantivy index at `<path>/fulltext/`, creating it (and the
    /// `key`/`content` schema described on [`FulltextIndex`]) if it does
    /// not already exist.
    pub fn open_or_create(path: &Path) -> Result<Self> {
        use tantivy::schema::{STORED, STRING, Schema, TEXT};

        let fulltext_dir = path.join("fulltext");
        std::fs::create_dir_all(&fulltext_dir).map_err(|source| crate::error::Error::Io {
            path: fulltext_dir.clone(),
            source,
        })?;

        let meta_path = fulltext_dir.join("meta.json");
        let mut reindex_required = false;

        // Does the EXISTING index lack `key_terms`? Two ways that happens, and
        // both need populating:
        //
        //   1. it is a v1 index built before the C53 fix (schema immutable, so
        //      it cannot be upgraded in place);
        //   2. it is a freshly created or stray directory whose index was never
        //      populated — `meta_path` may not even exist.
        //
        // Case 2 is a REAL bug found on 2026-09-22: keying the check on
        // `meta_path.exists()` meant a data dir whose `fulltext/` held only a
        // stray `meta.json` was treated as current, served an EMPTY index, and
        // reported health 200 while keyword search returned nothing — the same
        // "looks healthy, does nothing" class as the backup script that exited 0.
        //
        // So the test is on the SCHEMA, not on the directory's history.
        let schema_ok = if meta_path.exists() {
            let idx = tantivy::Index::open_in_dir(&fulltext_dir)?;
            idx.schema().get_field("key_terms").is_ok()
        } else {
            false
        };
        // The CONTENTS version matters as much as the schema: fix (c) added tags
        // to what is written without changing a single field, so an index would
        // otherwise keep serving stale contents forever. Caught by a deploy whose
        // verification correctly reported "no rebuild line" — which WAS the bug.
        let version_ok = read_index_version(&fulltext_dir) == Some(INDEX_VERSION);
        let pre_c53 = !schema_ok || !version_ok;

        // Only a directory that exists and holds a v1 index is worth retiring.
        // When there is no index at all, `create_in_dir` below handles it and
        // there is nothing to preserve.
        if pre_c53 && meta_path.exists() {
            // RETIRE, never delete (standing rule). A fulltext index is derived,
            // so it is rebuildable — but the old bytes are kept until the new
            // path has proven itself, exactly as the concept-graph snapshot was
            // handled in spec-05.
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let retired = fulltext_dir.with_extension(format!("v1-retired-{ts}"));
            std::fs::rename(&fulltext_dir, &retired).map_err(|source| crate::error::Error::Io {
                path: retired.clone(),
                source,
            })?;
            tracing::info!(
                retired = %retired.display(),
                "fulltext index predates `key_terms` (register C53); retired and rebuilding"
            );
            std::fs::create_dir_all(&fulltext_dir).map_err(|source| crate::error::Error::Io {
                path: fulltext_dir.clone(),
                source,
            })?;
            reindex_required = true;
        }

        let index_exists = meta_path.exists();
        let (index, key_field, content_field, key_terms_field) = if index_exists {
            // Open an existing index and retrieve fields from the stored schema.
            let index = tantivy::Index::open_in_dir(&fulltext_dir)?;
            let schema = index.schema();
            let key_field = schema.get_field("key").map_err(|_| {
                tantivy::TantivyError::SchemaError("field 'key' not found".to_string())
            })?;
            let content_field = schema.get_field("content").map_err(|_| {
                tantivy::TantivyError::SchemaError("field 'content' not found".to_string())
            })?;
            let key_terms_field = schema.get_field("key_terms").map_err(|_| {
                tantivy::TantivyError::SchemaError("field 'key_terms' not found".to_string())
            })?;
            (index, key_field, content_field, key_terms_field)
        } else {
            // Create a new index. `key_terms` is TEXT and NOT stored: the key is
            // already stored in `key_field`, so storing it twice would double the
            // index size for no gain — we only need it to be SEARCHABLE.
            let mut builder = Schema::builder();
            let key_field = builder.add_text_field("key", STRING | STORED);
            let content_field = builder.add_text_field("content", TEXT);
            let key_terms_field = builder.add_text_field("key_terms", TEXT);
            let schema = builder.build();
            let index = tantivy::Index::create_in_dir(&fulltext_dir, schema)?;
            (index, key_field, content_field, key_terms_field)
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

        // F06 (Opus full-codebase review 2026-12-16): the version is stamped AFTER the caller's
        // repopulate commits (`stamp_version()`), never here — stamping first meant a crash
        // mid-reindex left an EMPTY index marked current, and boot never repopulated it.

        Ok(Self {
            index,
            schema,
            key_field,
            content_field,
            key_terms_field,
            // A directory with no index at all was just given an EMPTY one, so it
            // needs populating exactly as a retired v1 index does.
            reindex_required: reindex_required || !index_exists,
            dir: fulltext_dir.clone(),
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
    pub fn index_item(&self, key: &str, content: &str, tags: &[String]) -> Result<()> {
        use tantivy::Term;
        use tantivy::doc;

        let mut writer = self.writer.lock().unwrap();
        // Idempotent delete of any prior entry for this key.
        let delete_term = Term::from_field_text(self.key_field, key);
        writer.delete_term(delete_term);
        // Add the new document. `key_terms` carries the key so the item is
        // reachable by its own name (register C53): querying
        // `agent-memory-containerfile` must match an item whose key is exactly
        // that, even when the term never appears in its content.
        writer.add_document(doc!(
            self.key_field => key,
            self.content_field => content,
            self.key_terms_field => Self::identity_terms_text(key, tags),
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

    /// spec-08 R7: `true` iff a **committed** document whose `key_field`
    /// equals `key` exactly is visible to the current (manually-reloaded)
    /// reader. An exact term query on `key_field`, never the lenient query
    /// parser [`search`][Self::search] uses — this is an identity check, not
    /// a relevance search.
    pub fn contains_key(&self, key: &str) -> Result<bool> {
        use tantivy::Term;
        use tantivy::collector::Count;
        use tantivy::query::TermQuery;
        use tantivy::schema::IndexRecordOption;

        let searcher = self.reader.searcher();
        let term = Term::from_field_text(self.key_field, key);
        let query = TermQuery::new(term, IndexRecordOption::Basic);
        let count = searcher.search(&query, &Count)?;
        Ok(count > 0)
    }

    /// spec-08 R7: remove `key`'s document **only if** `gate` (called WHILE
    /// holding the writer lock) returns `Ok(true)`. Returns the gate's bool;
    /// a gate `Err` is propagated and nothing is deleted.
    ///
    /// # Lock order: fulltext writer -> redb write txn — and why the reverse
    /// can never occur
    ///
    /// The caller's `gate` closure is expected to run a conditional redb
    /// delete (`RedbStore::hard_delete_archived_unless_live`) — i.e. this
    /// call acquires the fulltext writer mutex FIRST, then opens a redb write
    /// transaction INSIDE it. That is deadlock-free because the only other
    /// path that touches both locks, `AgentMemory::store_insight`, does the
    /// two in the OPPOSITE order but never nested: it commits its redb write
    /// transaction to completion FIRST (`store.store_item_with_vector`),
    /// and only THEN calls `fulltext.index_item`, which briefly takes this
    /// same writer mutex. So at any instant at most one of the two
    /// (redb write txn, fulltext writer lock) is held while waiting on the
    /// other — a redb write transaction is never left open while blocked on
    /// the fulltext lock, so there is no cycle for a deadlock to form.
    ///
    /// This ordering is also why the gate runs UNDER the lock rather than
    /// before it: `store_insight` commits redb (making `key` live again)
    /// and only afterwards contends for this same writer mutex to index it.
    /// So while this call holds the writer lock, any concurrent
    /// `store_insight(key, ..)` either already committed its redb write
    /// before this call started (the gate's `ITEMS` check sees it live ->
    /// refuses the delete) or is still waiting on this writer lock and can
    /// only index `key` AFTER this call releases it (its `add_document` wins
    /// over our `delete_term`, since both are buffered in commit order). No
    /// interleaving can delete a live item's document.
    pub fn remove_item_if<F: FnOnce() -> Result<bool>>(&self, key: &str, gate: F) -> Result<bool> {
        use tantivy::Term;
        let mut writer = self.writer.lock().unwrap();
        let proceed = gate()?;
        if proceed {
            let term = Term::from_field_text(self.key_field, key);
            writer.delete_term(term);
        }
        Ok(proceed)
    }

    /// Token text for an item's IDENTITY terms — its key segments and its tags —
    /// stored in the `key_terms` field.
    ///
    /// WHAT ACTUALLY MAKES THIS WORK: putting the key into a field that is
    /// **searched at all**. `fulltext.rs` used to build its `QueryParser` over
    /// `content_field` alone, so a term living only in an item's key could never
    /// match (register C53) — 135 of 141 unreachable production items had exactly
    /// that shape.
    ///
    /// The `>= 2 char` segment filter is the only real logic here. The join is NOT
    /// the mechanism: tantivy's default tokenizer splits on non-alphanumeric
    /// characters, so `a/b-c` and `a b c` produce identical tokens — verified by
    /// falsification (replacing this function's body with the raw key left every
    /// test passing). It is kept because it states the intent and costs nothing, not
    /// because the search depends on it.
    fn identity_terms_text(key: &str, tags: &[String]) -> String {
        // Associated (not free) because it lives inside the impl block; kept as a
        // plain fn so it cannot be confused with the public API.

        let mut parts: Vec<&str> = key
            .split('/')
            .filter(|seg| seg.chars().count() >= 2)
            .collect();
        // C53 fix (c): TAGS ARE INDEXED HERE TOO. Measured 2026-09-22/23: 152 of
        // 210 unreachable items had a tag among their query terms, and tags
        // appeared in NO field of this index — so those queries were
        // unanswerable by construction. A missing field is not a ranking
        // problem, so no amount of IDF tuning could have fixed it.
        //
        // `type:` tags are INCLUDED deliberately: they are how the type-filter
        // path narrows results, and they cost one token each.
        for t in tags {
            if t.chars().count() >= 2 {
                parts.push(t.as_str());
            }
        }
        parts.join(" ")
    }

    /// Run a BM25 query over `content` + `key_terms`, returning up to `k`
    /// `(key, bm25_score)` pairs sorted by descending score.
    ///
    /// BOTH fields are searched. Content alone was the measured cause of 135
    /// unreachable items (register C53): a term living in an item's key could
    /// never match, and `key_terms` now carries the key so it can.
    ///
    /// AND-FIRST WAS TRIED AND REJECTED (2026-09-22). The idea was to run the
    /// query with every term REQUIRED first, then fill from an OR pass, to stop
    /// rare-term matches being diluted by common ones. Measured on the live
    /// corpus it changed nothing — 7.6% unreachable before, 7.7% after — because
    /// requiring all terms EXCLUDES the very items the change was meant to
    /// recover: a target matching only the rare term fails the strict pass, and
    /// when `k` items match all terms the slots fill and the relaxed pass never
    /// runs. It trades dilution for exclusion. Do not re-attempt without a
    /// different mechanism (e.g. per-term IDF boosting, tested against the probe).
    ///
    /// PARSES LENIENTLY (register C55). `QueryParser::parse_query` is strict:
    /// a query containing a bare `:` — `pair:amem-hold/3d5fdba9a354419e`, a
    /// conflict-hold tag; `t20260916_034614_91d59f:...:...`, an activity-row
    /// key segment, both real corpus shapes, not probe artifacts — is read as a
    /// `field:value` qualifier or (with two or more colons) fails the grammar
    /// outright, and `parse_query` errors the WHOLE query rather than the one
    /// bad clause. Measured on a verified production corpus copy
    /// (`c55_decompose`, 1175 items): every one of the 297 items this made
    /// "unreachable" was this exact failure — 0 were absent from the index, 0
    /// were a genuine rank/dilution loss. `parse_query_lenient` turns an
    /// unparseable clause into "match nothing" for that clause alone instead of
    /// failing the whole query, so the OTHER terms still search normally.
    pub fn search(&self, query: &str, k: usize) -> Result<Vec<(String, f32)>> {
        use tantivy::collector::TopDocs;
        use tantivy::query::QueryParser;
        use tantivy::schema::Value;

        let searcher = self.reader.searcher();
        let qp =
            QueryParser::for_index(&self.index, vec![self.content_field, self.key_terms_field]);
        let (parsed, _lenient_errors) = qp.parse_query_lenient(query);
        let top = searcher.search(&parsed, &TopDocs::with_limit(k))?;

        let mut results = Vec::with_capacity(top.len());
        for (score, addr) in top {
            let doc: tantivy::TantivyDocument = searcher.doc(addr)?;
            // Retrieve the stored `key` field value.
            if let Some(value) = doc.get_first(self.key_field)
                && let Some(key_str) = value.as_str()
            {
                results.push((key_str.to_string(), score));
            }
        }
        Ok(results)
    }

    /// Number of documents currently in the committed index (F06 boot reconciliation and tests).
    pub fn doc_count(&self) -> usize {
        self.reader.searcher().num_docs() as usize
    }

    /// Write the INDEX_VERSION stamp (F06): call ONLY after a repopulate has been committed.
    pub fn stamp_version(&self) {
        let _ = std::fs::create_dir_all(&self.dir);
        let _ = write_index_version(&self.dir, INDEX_VERSION);
    }

    /// True when the index had to be recreated and must be repopulated from
    /// `ITEMS`. The caller owns that rebuild because only it can reach the store.
    pub fn reindex_required(&self) -> bool {
        self.reindex_required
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

    /// Collapse every committed segment into ONE (DEF-033). BM25 scores are f32 and are summed per
    /// segment, so two stores whose background commits split the same documents into different
    /// segments score the same query a few f32 ULPs apart. Merging gives both stores the same
    /// segment layout, making the comparison exact again. `Ok(false)` when there was nothing to do.
    pub fn merge_to_one_segment(&self) -> Result<bool> {
        let ids: Vec<tantivy::SegmentId> = self
            .reader
            .searcher()
            .segment_readers()
            .iter()
            .map(|r| r.segment_id())
            .collect();
        if ids.len() <= 1 {
            return Ok(false);
        }
        {
            let mut writer = self.writer.lock().unwrap();
            let merged = writer.merge(&ids);
            let _ = merged.wait();
            writer.commit()?;
        }
        self.reader.reload()?;
        self.commit_count
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(true)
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
