//! [`RedbStore`]: the `redb`-backed CRUD and archive-lifecycle
//! implementation described in `PLAN.md`'s "redb Schema" section.
//!
//! `redb` itself is a synchronous, embedded database (no async I/O), so
//! every method here is synchronous; [`crate::memory::AgentMemory`] is
//! responsible for wrapping calls into this module in `tokio::task::
//! block_in_place` where needed to avoid blocking the async executor on
//! larger writes/scans.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use chrono::{DateTime, Utc};

use redb::{ReadableTable, ReadableTableMetadata};
use serde::{Deserialize, Serialize};
// `Arc`/`AtomicUsize`/`Ordering` back both the `#[cfg(test)]`-only call
// counters below AND `archive_overwrite_count` (register C77), which is
// production observability and must be compiled unconditionally — so this
// import is no longer `#[cfg(test)]`-gated.
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use crate::error::Result;
use crate::store::schema::{
    ARCHIVE, ARCHIVE_VERSIONS, GLOBAL_KEYS, ITEMS, META, PENDING_VECTORS, SHARED_INDEX, TAG_INDEX,
    TOPIC_INDEX, USAGE, VECTORS,
};
use crate::types::{MemoryItem, MemoryScope, Metadata};

/// Internal envelope stored in the `ARCHIVE` table: wraps the original
/// [`MemoryItem`] together with the UTC timestamp at which it was archived.
///
/// Uses `bincode` for serialization, consistent with all other blobs in
/// this crate's `redb` tables.
#[derive(Serialize, Deserialize)]
struct ArchiveEnvelope {
    item: MemoryItem,
    archived_at: DateTime<Utc>,
}

/// Read-only census of the `ARCHIVE` table (register C77). See
/// [`RedbStore::archive_census`] for why the numbers are reported as they are.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ArchiveCensus {
    /// Total rows in `ARCHIVE`.
    pub rows: usize,
    /// Rows whose envelope did not deserialize. Counted, never skipped — an
    /// unreadable envelope would otherwise silently understate the table.
    pub unreadable: usize,
    /// Keys present in BOTH `ITEMS` and `ARCHIVE`. This is the precondition for
    /// C77's overwrite, so it is a **lower bound on exposure**, not proof that a
    /// body was lost: a key can legitimately be in both mid-restore.
    pub live_and_archived: usize,
    /// Keys present in BOTH `ITEMS` and `ARCHIVE` where the archived
    /// envelope's `item.metadata.timestamp` equals the live item's
    /// `metadata.timestamp`.
    ///
    /// This is **not proof of a past overwrite**: the original archived body,
    /// if it was ever overwritten, is already gone, and nothing recorded that
    /// it happened. A matching timestamp is a *suspect* signature consistent
    /// with "archived -> restored -> archived again" (C77) having occurred,
    /// but it is equally consistent with an innocent explanation: the restore
    /// rewrote byte-identical (or timestamp-identical) content and just
    /// happened to reuse the same timestamp. Read this as "worth a closer
    /// look", never as a count of confirmed data loss.
    pub overwrite_suspects: usize,
    /// Earliest `archived_at` seen, or `None` when the table is empty.
    pub oldest_archived_at: Option<DateTime<Utc>>,
    /// Latest `archived_at` seen, or `None` when the table is empty.
    pub newest_archived_at: Option<DateTime<Utc>>,
    /// Archived rows per UTC calendar day (`YYYY-MM-DD` -> count), ascending.
    pub per_date: std::collections::BTreeMap<String, usize>,
}

/// spec-08 R6: outcome of
/// [`RedbStore::hard_delete_archived_unless_live`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConditionalDelete {
    /// The key was archived and not live; its `ARCHIVE` (+ `VECTORS` /
    /// `PENDING_VECTORS`) rows were removed.
    Deleted,
    /// `key` is present in `ITEMS` — refused, nothing was written. This is
    /// the corrected-#5 race guard: a body must never be deleted while its
    /// original key is live again.
    LiveKeyPresent,
    /// `key` is not in `ARCHIVE` (already gone, or never archived).
    NotArchived,
}

/// Thin wrapper around a single `redb::Database` handle, exposing the
/// CRUD + archive-lifecycle operations every table in `store::schema`
/// participates in.
#[derive(Clone)]
pub struct RedbStore {
    /// The underlying `redb` database handle — behind a re-openable holder
    /// (register A25 / outage 2026-11-03). redb permanently poisons a
    /// `Database` after any storage I/O error ("Previous I/O error ...
    /// re-open the database", `redb::StorageError::PreviousIo`): commits
    /// then fail fast *forever* even though the failure was transient (the
    /// 2026-11-02 13:41 ENOSPC during a Rust build left the service
    /// read-OK/write-500 for 13h45m until a manual restart). The holder
    /// lets a healed store swap in a freshly opened handle at runtime.
    ///
    /// `RwLock<Option<Arc<Database>>>` — readers clone the `Arc` (cheap);
    /// the heal path briefly empties the slot, drops the poisoned handle and
    /// swaps a freshly opened one in (None only in that window; `db_handle`
    /// short-waits rather than failing).
    db: Arc<std::sync::RwLock<Option<Arc<redb::Database>>>>,

    /// Set once a heal has replaced the handle: `/v1/health` surfaces it as
    /// `store.was_healed` so an unattended degradation is visible to every
    /// caller (defect 3 of the 2026-10-30 outage register: nothing told
    /// anyone). Reset never — the fact survives for the process lifetime.
    healed_once: Arc<AtomicBool>,

    /// Directory this handle was opened from, exactly as passed to
    /// [`open`] — retained so the live store can report its own location
    /// (spec-01 Phase 2, R13d: store identity is derived from the live
    /// store, not echoed from config).
    dir_path: PathBuf,

    /// The database file this handle has open
    /// (`dir_path`/`agent-memory.redb`).
    db_path: PathBuf,

    /// Instrumentation counter: number of `list_all_keys()` calls made.
    /// Used by tests to verify single-scan optimization.
    #[cfg(test)]
    list_all_keys_call_count: Arc<AtomicUsize>,

    /// Instrumentation counter: number of `get_item()` calls made.
    /// Used by tests to verify batching optimization.
    #[cfg(test)]
    get_item_call_count: Arc<AtomicUsize>,

    /// Test-only fault injection: when non-zero, the next `store_item_impl`
    /// call decrements it and returns an error instead of writing.
    ///
    /// Register C67: the consolidation counters that count a write
    /// (`plans_held_inbox`, `archived`, `tagged_conflict`) used to be
    /// incremented only `if store.store_item(..).is_ok()`, so a failed write
    /// moved NO counter at all — a memory that was never written and never
    /// counted is indistinguishable from a plan that was never proposed. This
    /// hook exists so a test can make a write fail on purpose and prove the
    /// failure is counted, rather than asserting a counter sits at zero.
    #[cfg(test)]
    fail_next_store_item_calls: Arc<AtomicUsize>,

    /// Process-lifetime count of archive-overwrite events (register C77):
    /// how many times [`archive_item`][Self::archive_item] found an existing
    /// row already in `ARCHIVE` for the key it was about to write, and wrote
    /// over it anyway (the write itself is unchanged — this only observes
    /// it). Unlike the two call counters above, this is production
    /// observability, not a test aid: the consolidation pipeline reads it via
    /// [`archive_overwrite_count`][Self::archive_overwrite_count] every run,
    /// so the accessor is NOT `#[cfg(test)]`-gated.
    archive_overwrite_count: Arc<AtomicUsize>,
}

impl RedbStore {
    /// Open (creating if absent) the `redb` database at `path`, and ensure
    /// every table in `store::schema` exists (via an initial
    /// `WriteTransaction` that calls `open_table`/`open_multimap_table` for
    /// each `TableDefinition`/`MultimapTableDefinition` — `redb` creates
    /// tables lazily on first `open_table` inside a write transaction).
    pub fn open(path: &Path) -> Result<Self> {
        std::fs::create_dir_all(path).map_err(|source| crate::error::Error::Io {
            path: path.to_path_buf(),
            source,
        })?;

        let db_path = path.join("agent-memory.redb");
        let db = std::sync::Arc::new(redb::Database::create(&db_path)?);

        // Open every table in a single write transaction so redb creates them
        // all if they do not yet exist (tables are created lazily).
        let wtxn = db.begin_write()?;
        {
            let _items = wtxn.open_table(ITEMS)?;
            let _archive = wtxn.open_table(ARCHIVE)?;
            let _archive_versions = wtxn.open_table(ARCHIVE_VERSIONS)?;
            let _vectors = wtxn.open_table(VECTORS)?;
            let _pending_vectors = wtxn.open_table(PENDING_VECTORS)?;
            let _meta = wtxn.open_table(META)?;
            let _global_keys = wtxn.open_table(GLOBAL_KEYS)?;
            let _topic_index = wtxn.open_multimap_table(TOPIC_INDEX)?;
            let _shared_index = wtxn.open_multimap_table(SHARED_INDEX)?;
            let _tag_index = wtxn.open_multimap_table(TAG_INDEX)?;
            let _usage = wtxn.open_table(USAGE)?;
        }
        wtxn.commit()?;

        Ok(Self {
            db: Arc::new(std::sync::RwLock::new(Some(db))),
            healed_once: Arc::new(AtomicBool::new(false)),
            dir_path: path.to_path_buf(),
            db_path: db_path.clone(),
            #[cfg(test)]
            list_all_keys_call_count: Arc::new(AtomicUsize::new(0)),
            #[cfg(test)]
            get_item_call_count: Arc::new(AtomicUsize::new(0)),
            #[cfg(test)]
            fail_next_store_item_calls: Arc::new(AtomicUsize::new(0)),
            archive_overwrite_count: Arc::new(AtomicUsize::new(0)),
        })
    }

    /// Live-store identity + content snapshot for `GET /v1/health`
    /// (spec-01 Phase 2, R13b/R13d).
    ///
    /// `live_items` is the row count of the `ITEMS` table — the live,
    /// non-archived items — read from THIS handle, never from config.
    /// `db_file`/`data_dir` are [`std::fs::canonicalize`]d from the paths
    /// this handle was opened with (absolute, symlinks resolved); `None`
    /// when a path cannot be resolved (e.g. the directory vanished
    /// mid-run) — the caller reports that as data, never as a failure.
    pub fn stats(&self) -> Result<crate::memory::StoreStats> {
        let live_items = {
            let rtxn = self.db_handle().begin_read()?;
            let items = rtxn.open_table(ITEMS)?;
            items.len()?
        };
        let db_file = std::fs::canonicalize(&self.db_path)
            .ok()
            .map(|p| p.to_string_lossy().into_owned());
        let data_dir = std::fs::canonicalize(&self.dir_path)
            .ok()
            .map(|p| p.to_string_lossy().into_owned());
        Ok(crate::memory::StoreStats {
            data_dir,
            db_file,
            live_items,
            was_healed: self.was_healed(),
        })
    }

    /// Snapshot of the current `redb` handle (cheap `Arc` clone). Every
    /// method that needs the database takes this instead of touching
    /// `self.db` directly, so a healed handle is picked up on the NEXT call
    /// automatically. `None` only inside the heal's swap window — a caller
    /// hitting it short-waits (the heal finishes in milliseconds unless the
    /// filesystem is still full) and falls back to the old handle clone.
    fn db_handle(&self) -> Arc<redb::Database> {
        for _ in 0..50 {
            if let Some(db) = self.db.read().expect("redb handle lock poisoned").as_ref() {
                return db.clone();
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // Heal window open for ~1 s with no swap (filesystem still full):
        // serve the last known handle — redb may still refuse writes, the
        // retry loop will classify again.
        self.db
            .read()
            .expect("redb handle lock poisoned")
            .as_ref()
            .cloned()
            .expect("redb handle slot empty after wait")
    }

    /// Was the store ever healed (handle swapped) in this process? Surfaced
    /// by `/v1/health` — see [`Self::healed_once`].
    pub fn was_healed(&self) -> bool {
        self.healed_once.load(Ordering::Relaxed)
    }

    /// Test/contract surface for the heal classification rules: runs the
    /// same [`Self::heal`] path production traffic reaches through the
    /// write wrappers. `pub` so `tests/` can drive the classification
    /// contract (recoverable => heal; anything else => refused, original
    /// error handed back); NOT part of the `MemoryService` seam.
    #[doc(hidden)]
    pub fn heal_public(&self, trigger: crate::error::Error) -> Result<()> {
        self.heal(trigger)
    }

    /// Is this low-level redb storage error heal-classified?
    ///
    /// `PreviousIo` (the poisoned-handle state itself) and ANY raw `Io`
    /// error trigger a heal — the heal's own re-open is what proves whether
    /// the FS recovered (transient ENOSPC vs a real media failure; on
    /// re-open failure the original error propagates either way). Unknown
    /// future variants (`#[non_exhaustive]`) refuse: fail-safe, heal only
    /// on the shapes the outage actually produced.
    fn storage_error_is_transient(s: &redb::StorageError) -> bool {
        matches!(
            s,
            redb::StorageError::PreviousIo | redb::StorageError::Io(_)
        )
    }

    /// Open a fresh `redb` handle and swap it into the holder — the heal
    /// path (register A25). Called ONLY after a storage-error classification
    /// (ENOSPC / `PreviousIo` / closed-db), never speculatively.
    ///
    /// The old poisoned handle is dropped when the last outstanding clone of
    /// its `Arc` goes out of scope; redb releases the file lock on drop, so
    /// `Database::create` can acquire it again.
    ///
    /// ENOSPC is the expected trigger (a parallel Rust build fills the FS for
    /// minutes): before re-opening we wait — up to 60 s, polling every 2 s —
    /// for space to come back, because an immediate retry would otherwise
    /// burn the one retry against a still-full filesystem. On a heal that
    /// does not stick the ORIGINAL error propagates: this request fails as
    /// before, and the NEXT request retries the heal.
    fn heal(&self, trigger: crate::error::Error) -> Result<()> {
        // Fail-safe guards: an unexpected classification must REFUSE, not
        // heal blindly (HARD RULE 0b — checks must fail safe). `Error` is
        // not `Clone` (it embeds `io::Error`), so the trigger is consumed:
        // non-transient errors are handed back unchanged and the caller's
        // request fails exactly as it would have without the heal path.
        //
        // Classification follows the REAL error paths (outage 2026-11-02
        // 13:41: ENOSPC at commit, then every later commit refused fast
        // with PreviousIo): the redb commit/transaction enums wrap a public
        // `Storage(StorageError)` variant, so the heal looks INSIDE them.
        // `Error::Io` (fs errors from crate code, and the C67 test-injected
        // failure) is accepted ONLY as StorageFull — a test-injected failure
        // must stay counted, never healed over.
        let transient = match &trigger {
            crate::error::Error::StorageCommit(redb::CommitError::Storage(s)) => {
                Self::storage_error_is_transient(s)
            }
            crate::error::Error::StorageTransaction(e) => match &**e {
                redb::TransactionError::Storage(s) => Self::storage_error_is_transient(s),
                _ => false,
            },
            crate::error::Error::StorageLowLevel(s) => Self::storage_error_is_transient(s),
            crate::error::Error::Io { source, .. } => {
                source.kind() == std::io::ErrorKind::StorageFull
            }
            _ => false,
        };
        if !transient {
            return Err(trigger);
        }

        // ENOSPC: wait for the filesystem to breathe (a Rust build fills +
        // frees in minutes) before spending the re-open.
        let enospc = matches!(
            trigger,
            crate::error::Error::StorageLowLevel(redb::StorageError::Io(ref e))
                if e.kind() == std::io::ErrorKind::StorageFull
        );
        if enospc {
            for _ in 0..30 {
                let probe = self.dir_path.join(".heal-probe");
                match std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&probe)
                    .and_then(|f| f.sync_all())
                {
                    Ok(_) => break,
                    Err(e) if e.kind() == std::io::ErrorKind::StorageFull => {
                        std::thread::sleep(std::time::Duration::from_secs(2));
                    }
                    Err(_) => break, // different failure: let the re-open decide
                }
            }
            let _ = std::fs::remove_file(self.dir_path.join(".heal-probe"));
        }

        // Take the old (poisoned) handle out of the slot first: redb holds an
        // exclusive file lock per `Database`, so `Database::create` fails with
        // `DatabaseAlreadyOpen` until the old handle is actually dropped —
        // which happens when the last in-flight clone drains (the slot's own
        // Arc counts; dropping it here releases THIS clone immediately).
        let poisoned = {
            let mut slot = self.db.write().expect("redb handle lock poisoned");
            slot.take()
        };
        // Drop the slot's own clone NOW (not held across the retry loop —
        // holding it would keep the file lock and starve the re-open).
        drop(poisoned);
        let mut fresh = None;
        let mut last_open_error = None;
        for _ in 0..50 {
            match redb::Database::create(&self.db_path) {
                Ok(f) => {
                    fresh = Some(f);
                    break;
                }
                Err(redb::DatabaseError::DatabaseAlreadyOpen) => {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                Err(e) => {
                    last_open_error = Some(e);
                    break;
                }
            }
        }
        let fresh = match (fresh, last_open_error) {
            (Some(f), _) => f,
            (None, Some(e)) => {
                // Slot empty and re-open failed: put SOMETHING back so the
                // process is not left handleless — the old handle is gone,
                // so re-arm by failing this heal and letting a later request
                // retry (db_handle's None-window wait keeps callers alive).
                return Err(crate::error::Error::StorageDatabase(e));
            }
            (None, None) => {
                return Err(crate::error::Error::InvalidConfig(
                    "heal: could not re-open the redb handle after 5 s of DatabaseAlreadyOpen \
                     (an in-flight transaction is still draining or the file lock is stuck)"
                        .to_string(),
                ));
            }
        };
        {
            let mut slot = self.db.write().expect("redb handle lock poisoned");
            *slot = Some(Arc::new(fresh));
        }
        self.healed_once.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Atomically store `item`: writes the record itself into `ITEMS`, and
    /// maintains every relevant index table in the **same**
    /// `redb::WriteTransaction`.
    ///
    /// If `item.key` already existed, the old record's index entries are
    /// first removed (read from the previous `ITEMS` value inside the same
    /// transaction) so indices never drift.
    pub fn store_item(&self, item: &MemoryItem) -> Result<()> {
        self.store_item_impl(item, None)
    }

    /// Like [`store_item`][Self::store_item], but also writes the item's
    /// raw embedding into the `VECTORS` table inside the **same**
    /// `redb::WriteTransaction`.
    ///
    /// Phase 3 hot-path variant: `AgentMemory::store_insight` previously
    /// issued two write transactions per insight (item, then vector),
    /// paying two commit fsyncs. One transaction halves the durable-write
    /// cost per store and makes the vector row atomic with the item record
    /// (an item can no longer be durable while its vector write is lost to
    /// a crash between the two transactions).
    pub fn store_item_with_vector(&self, item: &MemoryItem, embedding: &[f32]) -> Result<()> {
        self.store_item_impl(item, Some(embedding))
    }

    fn store_item_impl(&self, item: &MemoryItem, embedding: Option<&[f32]>) -> Result<()> {
        // Heal-retry wrapper (register A25): a transient storage failure
        // (ENOSPC during a parallel Rust build, then `PreviousIo`) must not
        // kill the service. First attempt; on a recoverable storage error,
        // heal (re-open the handle; wait for space on ENOSPC) and retry ONCE.
        // Non-transient errors pass through `heal` unchanged.
        match self.store_item_impl_once(item, embedding) {
            Ok(()) => Ok(()),
            Err(error) => {
                self.heal(error)?;
                self.store_item_impl_once(item, embedding)
            }
        }
    }

    fn store_item_impl_once(&self, item: &MemoryItem, embedding: Option<&[f32]>) -> Result<()> {
        // Register C67 — test-only fault injection, see the field doc. Must be
        // the FIRST thing this function does so a failing write cannot leave a
        // half-applied transaction behind.
        #[cfg(test)]
        if self.fail_next_store_item_calls.load(Ordering::Relaxed) > 0 {
            self.fail_next_store_item_calls
                .fetch_sub(1, Ordering::Relaxed);
            return Err(crate::error::Error::Io {
                path: self.db_path.clone(),
                source: std::io::Error::other("injected store_item failure (test-only)"),
            });
        }

        let wtxn = self.db_handle().begin_write()?;
        {
            if let Some(embedding) = embedding {
                let mut vectors_table = wtxn.open_table(VECTORS)?;
                vectors_table.insert(item.key.as_str(), encode_vector(embedding).as_slice())?;
            }
            let mut items_table = wtxn.open_table(ITEMS)?;
            let mut topic_table = wtxn.open_multimap_table(TOPIC_INDEX)?;
            let mut global_table = wtxn.open_table(GLOBAL_KEYS)?;
            let mut shared_table = wtxn.open_multimap_table(SHARED_INDEX)?;
            let mut tag_table = wtxn.open_multimap_table(TAG_INDEX)?;

            // Remove stale index entries for a pre-existing item with the same key.
            // The AccessGuard from `items_table.get()` borrows `items_table` immutably,
            // so we deserialize immediately to drop the guard before any mutable operations.
            let maybe_old: Option<MemoryItem> = match items_table.get(item.key.as_str())? {
                Some(guard) => Some(bincode::deserialize(guard.value())?),
                None => None,
            };
            if let Some(old_item) = maybe_old {
                remove_item_index_entries(
                    &old_item,
                    &mut topic_table,
                    &mut global_table,
                    &mut shared_table,
                    &mut tag_table,
                )?;
            }

            // Serialize and insert the new item.
            let bytes = bincode::serialize(item)?;
            items_table.insert(item.key.as_str(), bytes.as_slice())?;

            // Always index by provenance topic.
            topic_table.insert(item.metadata.topic.as_str(), item.key.as_str())?;

            // Index by scope.
            match &item.metadata.scope {
                MemoryScope::Topic(t) if t != &item.metadata.topic => {
                    // Scope topic differs from provenance topic — index under both.
                    topic_table.insert(t.as_str(), item.key.as_str())?;
                }
                MemoryScope::Topic(_) => {
                    // Same as metadata.topic, already inserted above.
                }
                MemoryScope::Global => {
                    global_table.insert(item.key.as_str(), ())?;
                }
                MemoryScope::Shared(topics) => {
                    for t in topics {
                        shared_table.insert(t.as_str(), item.key.as_str())?;
                    }
                }
            }

            // Index every tag.
            for tag in &item.metadata.tags {
                tag_table.insert(tag.as_str(), item.key.as_str())?;
            }
        }
        wtxn.commit()?;
        Ok(())
    }

    /// Look up a single item by key in the `ITEMS` table. Returns `Ok(None)`
    /// if absent (including if it has been archived — archived items live
    /// only in `ARCHIVE`, not `ITEMS`).
    pub fn get_item(&self, key: &str) -> Result<Option<MemoryItem>> {
        #[cfg(test)]
        self.get_item_call_count.fetch_add(1, Ordering::Relaxed);

        let rtxn = self.db_handle().begin_read()?;
        let table = rtxn.open_table(ITEMS)?;
        match table.get(key)? {
            Some(guard) => {
                let item: MemoryItem = bincode::deserialize(guard.value())?;
                Ok(Some(item))
            }
            None => Ok(None),
        }
    }

    /// Batch-retrieve multiple items by keys, opening ONE read transaction.
    ///
    /// Returns a Vec where each element corresponds to the input key at the
    /// same index. Missing keys map to `None` entries (never fail the whole
    /// batch). This is more efficient than repeated `get_item()` calls because
    /// it amortizes transaction overhead and table opening across all keys.
    ///
    /// Used by `retrieve_semantic`, `retrieve_for_topic`, `retrieve_by_tag`,
    /// and `consolidate()` to resolve candidate keys to full items.
    pub fn get_items_batch(&self, keys: &[String]) -> Result<Vec<Option<MemoryItem>>> {
        let rtxn = self.db_handle().begin_read()?;
        let table = rtxn.open_table(ITEMS)?;

        let mut results = Vec::with_capacity(keys.len());
        for key in keys {
            match table.get(key.as_str())? {
                Some(guard) => {
                    match bincode::deserialize(guard.value()) {
                        Ok(item) => results.push(Some(item)),
                        Err(_) => results.push(None), // Skip corrupt entries
                    }
                }
                None => results.push(None),
            }
        }

        Ok(results)
    }

    /// Soft-delete: move the item from `ITEMS` (and every index table) into
    /// `ARCHIVE`, tagged with the current UTC timestamp. One atomic
    /// `WriteTransaction`.
    ///
    /// Also removes the item's `VECTORS` (and `PENDING_VECTORS`) row in the
    /// same transaction, so the startup HNSW rebuild
    /// (`AgentMemory::new` reading [`all_vectors`][Self::all_vectors])
    /// reflects deletions across restarts.
    pub fn archive_item(&self, key: &str) -> Result<()> {
        match self.archive_item_once(key) {
            Ok(()) => Ok(()),
            Err(error) => {
                self.heal(error)?;
                self.archive_item_once(key)
            }
        }
    }

    /// Keep a VERSIONED archive copy of `item` (Opus full codebase review 2026-12-16, F03a/c) —
    /// the item stays live in ITEMS; only its body is preserved in ARCHIVE_VERSIONS under
    /// `"{key}@{archived_at_nanos}"`. Used before a merge overwrites the canonical body.
    pub fn archive_version(&self, item: &MemoryItem) -> Result<()> {
        match self.archive_version_once(item) {
            Ok(()) => Ok(()),
            Err(error) => {
                self.heal(error)?;
                self.archive_version_once(item)
            }
        }
    }

    fn archive_version_once(&self, item: &MemoryItem) -> Result<()> {
        let wtxn = self.db_handle().begin_write()?;
        {
            let mut versions_table = wtxn.open_table(ARCHIVE_VERSIONS)?;
            let envelope = ArchiveEnvelope {
                item: item.clone(),
                archived_at: Utc::now(),
            };
            let bytes = bincode::serialize(&envelope)?;
            let version_key = format!(
                "{}@{}",
                item.key,
                envelope.archived_at.timestamp_nanos_opt().unwrap_or(0)
            );
            versions_table.insert(version_key.as_str(), bytes.as_slice())?;
        }
        wtxn.commit()?;
        Ok(())
    }

    /// The versioned archive bodies kept for `key` (oldest insertion order is by key suffix;
    /// returned sorted by the stored `archived_at`), for tests and operations.
    pub fn archive_versions(&self, key: &str) -> Result<Vec<MemoryItem>> {
        let rtxn = self.db_handle().begin_read()?;
        let table = rtxn.open_table(ARCHIVE_VERSIONS)?;
        let prefix = format!("{key}@");
        let mut rows: Vec<(String, MemoryItem)> = Vec::new();
        for row in table.iter()? {
            let (k, v) = row?;
            let k = k.value().to_string();
            if k.starts_with(&prefix) {
                let envelope: ArchiveEnvelope = bincode::deserialize(v.value())?;
                rows.push((k, envelope.item));
            }
        }
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(rows.into_iter().map(|(_, item)| item).collect())
    }

    /// Number of ARCHIVE_VERSIONS rows for `key` (census / tests).
    pub fn archive_version_count(&self, key: &str) -> Result<usize> {
        let rtxn = self.db_handle().begin_read()?;
        let table = rtxn.open_table(ARCHIVE_VERSIONS)?;
        let prefix = format!("{key}@");
        let mut n = 0usize;
        for row in table.iter()? {
            let (k, _) = row?;
            if k.value().starts_with(&prefix) {
                n += 1;
            }
        }
        Ok(n)
    }

    fn archive_item_once(&self, key: &str) -> Result<()> {
        let wtxn = self.db_handle().begin_write()?;
        {
            let mut items_table = wtxn.open_table(ITEMS)?;
            let mut archive_table = wtxn.open_table(ARCHIVE)?;
            let mut vectors_table = wtxn.open_table(VECTORS)?;
            let mut pending_table = wtxn.open_table(PENDING_VECTORS)?;
            let mut topic_table = wtxn.open_multimap_table(TOPIC_INDEX)?;
            let mut global_table = wtxn.open_table(GLOBAL_KEYS)?;
            let mut shared_table = wtxn.open_multimap_table(SHARED_INDEX)?;
            let mut tag_table = wtxn.open_multimap_table(TAG_INDEX)?;

            // Read and deserialize the item before dropping the guard so we can
            // call `remove` without a conflicting mutable borrow on `items_table`.
            let item: MemoryItem = match items_table.get(key)? {
                Some(guard) => bincode::deserialize(guard.value())?,
                None => return Ok(()), // Already absent, nothing to archive.
            };

            // Remove from ITEMS.
            items_table.remove(key)?;

            // Remove the persisted embedding so the startup rebuild does not
            // resurrect this item in the vector index.
            vectors_table.remove(key)?;
            pending_table.remove(key)?;

            // Remove all index entries for this item.
            remove_item_index_entries(
                &item,
                &mut topic_table,
                &mut global_table,
                &mut shared_table,
                &mut tag_table,
            )?;

            // Register C77 / F03c (Opus full codebase review 2026-12-16): a second archive of the
            // same key used to REPLACE the first body (archive -> restore -> archive). The prior
            // body is now MOVED to ARCHIVE_VERSIONS (`key@<archived_at_nanos>`) before the new one
            // takes the ARCHIVE slot; nothing is lost. The C77 warn line and the process-lifetime
            // counter stay — they are the evidence of how often the event happens.
            if let Some(existing) = archive_table.get(key)? {
                let existing_bytes = existing.value().to_vec();
                drop(existing);
                let prior: ArchiveEnvelope = bincode::deserialize(&existing_bytes)?;
                let version_key = format!(
                    "{key}@{}",
                    prior.archived_at.timestamp_nanos_opt().unwrap_or(0)
                );
                let mut versions_table = wtxn.open_table(ARCHIVE_VERSIONS)?;
                versions_table.insert(version_key.as_str(), existing_bytes.as_slice())?;
                tracing::warn!(
                    key,
                    version = %version_key,
                    "C77: archive_item is replacing an already-archived body for this key \
                     (archive -> restore -> archive) — the prior body is kept in ARCHIVE_VERSIONS"
                );
                self.archive_overwrite_count.fetch_add(1, Ordering::Relaxed);
            }

            // Insert into ARCHIVE with current timestamp.
            let envelope = ArchiveEnvelope {
                item,
                archived_at: Utc::now(),
            };
            let bytes = bincode::serialize(&envelope)?;
            archive_table.insert(key, bytes.as_slice())?;
        }
        wtxn.commit()?;
        Ok(())
    }

    /// Hard delete: permanently remove `key` from `ARCHIVE` (and,
    /// defensively, `VECTORS`/`PENDING_VECTORS` if still present). Per
    /// `PLAN.md`, `consolidate()` never calls this directly on a live
    /// (`ITEMS`) item — only on entries already in `ARCHIVE` past their
    /// grace period.
    pub fn hard_delete_item(&self, key: &str) -> Result<()> {
        match self.hard_delete_item_once(key) {
            Ok(()) => Ok(()),
            Err(error) => {
                self.heal(error)?;
                self.hard_delete_item_once(key)
            }
        }
    }

    fn hard_delete_item_once(&self, key: &str) -> Result<()> {
        let wtxn = self.db_handle().begin_write()?;
        {
            let mut archive_table = wtxn.open_table(ARCHIVE)?;
            let mut vectors_table = wtxn.open_table(VECTORS)?;
            let mut pending_table = wtxn.open_table(PENDING_VECTORS)?;

            archive_table.remove(key)?;
            // F03c: a permanent delete removes the key's archive versions too (eviction is the
            // only caller; an archive version is never deleted by anything else).
            {
                let mut versions_table = wtxn.open_table(ARCHIVE_VERSIONS)?;
                let prefix = format!("{key}@");
                let doomed: Vec<String> = versions_table
                    .iter()?
                    .filter_map(|row| row.ok())
                    .map(|(k, _)| k.value().to_string())
                    .filter(|k| k.starts_with(&prefix))
                    .collect();
                for k in doomed {
                    versions_table.remove(k.as_str())?;
                }
            }
            // Defensive cleanup of vector tables if entries exist.
            vectors_table.remove(key)?;
            pending_table.remove(key)?;
        }
        wtxn.commit()?;
        Ok(())
    }

    /// List item keys indexed under `topic` in `TOPIC_INDEX`.
    pub fn list_by_topic(&self, topic: &str) -> Result<Vec<String>> {
        let rtxn = self.db_handle().begin_read()?;
        let table = rtxn.open_multimap_table(TOPIC_INDEX)?;
        let mut keys = Vec::new();
        let range = table.get(topic)?;
        for entry in range {
            keys.push(entry?.value().to_string());
        }
        Ok(keys)
    }

    /// List item keys indexed under `tag` in `TAG_INDEX`.
    pub fn list_by_tag(&self, tag: &str) -> Result<Vec<String>> {
        let rtxn = self.db_handle().begin_read()?;
        let table = rtxn.open_multimap_table(TAG_INDEX)?;
        let mut keys = Vec::new();
        let range = table.get(tag)?;
        for entry in range {
            keys.push(entry?.value().to_string());
        }
        Ok(keys)
    }

    /// List every item key present in `GLOBAL_KEYS`.
    pub fn list_global(&self) -> Result<Vec<String>> {
        let rtxn = self.db_handle().begin_read()?;
        let table = rtxn.open_table(GLOBAL_KEYS)?;
        let mut keys = Vec::new();
        for entry in table.iter()? {
            let (key_guard, _val) = entry?;
            keys.push(key_guard.value().to_string());
        }
        Ok(keys)
    }

    /// List item keys indexed under `topic` in `SHARED_INDEX` (items shared
    /// with this topic).
    pub fn list_shared_with(&self, topic: &str) -> Result<Vec<String>> {
        let rtxn = self.db_handle().begin_read()?;
        let table = rtxn.open_multimap_table(SHARED_INDEX)?;
        let mut keys = Vec::new();
        let range = table.get(topic)?;
        for entry in range {
            keys.push(entry?.value().to_string());
        }
        Ok(keys)
    }

    /// List every item key present in the `ITEMS` table (all live items).
    /// Used by `consolidate()` for decay scanning and duplicate detection.
    pub fn list_all_keys(&self) -> Result<Vec<String>> {
        #[cfg(test)]
        self.list_all_keys_call_count
            .fetch_add(1, Ordering::Relaxed);

        let rtxn = self.db_handle().begin_read()?;
        let table = rtxn.open_table(ITEMS)?;
        let mut keys = Vec::new();
        for entry in table.iter()? {
            let (key_guard, _val) = entry?;
            keys.push(key_guard.value().to_string());
        }
        Ok(keys)
    }

    /// Persist the raw embedding for `key` into the `VECTORS` table.
    ///
    /// # Encoding
    ///
    /// Raw little-endian `f32` bytes (`4 * embedding.len()` bytes, no
    /// header). Chosen over `bincode` for the tightest possible fixed
    /// encoding: decoding is a length-divisibility check plus a
    /// `from_le_bytes` loop, with no serializer version coupling. See
    /// [`decode_vector`] for the corruption-tolerant inverse.
    ///
    /// Overwrites any existing row for `key`. Called from
    /// `AgentMemory::store_insight` right after [`store_item`][Self::store_item]
    /// (separate transaction — redb is single-writer, and the item record is
    /// the source of truth; a missing vector row only degrades that item to
    /// BM25-only retrieval after a restart).
    pub fn store_vector(&self, key: &str, embedding: &[f32]) -> Result<()> {
        self.store_vector_bytes(key, &encode_vector(embedding))
    }

    /// Write raw `bytes` into the `VECTORS` table under `key`.
    ///
    /// Prefer [`store_vector`][Self::store_vector]; this raw variant exists
    /// so tests can inject malformed rows to exercise the corrupt-row
    /// recovery path at startup.
    #[doc(hidden)]
    pub fn store_vector_bytes(&self, key: &str, bytes: &[u8]) -> Result<()> {
        match self.store_vector_bytes_once(key, bytes) {
            Ok(()) => Ok(()),
            Err(error) => {
                self.heal(error)?;
                self.store_vector_bytes_once(key, bytes)
            }
        }
    }

    #[doc(hidden)]
    fn store_vector_bytes_once(&self, key: &str, bytes: &[u8]) -> Result<()> {
        let wtxn = self.db_handle().begin_write()?;
        {
            let mut vectors_table = wtxn.open_table(VECTORS)?;
            vectors_table.insert(key, bytes)?;
        }
        wtxn.commit()?;
        Ok(())
    }

    /// Read the persisted embedding for `key` from the `VECTORS` table.
    ///
    /// Returns `Ok(None)` when the key has no row, **or** when the row is
    /// present but undecodable (corrupt) — in the latter case a
    /// `tracing::warn!` is emitted rather than an error, matching the
    /// startup-rebuild contract (a bad row must never break reads).
    pub fn stored_vector(&self, key: &str) -> Result<Option<Vec<f32>>> {
        let rtxn = self.db_handle().begin_read()?;
        let table = rtxn.open_table(VECTORS)?;
        match table.get(key)? {
            Some(guard) => {
                let bytes = guard.value();
                match decode_vector(bytes) {
                    Some(embedding) => Ok(Some(embedding)),
                    None => {
                        tracing::warn!(
                            key,
                            len = bytes.len(),
                            "undecodable VECTORS row (length not a multiple of 4); treating as absent"
                        );
                        Ok(None)
                    }
                }
            }
            None => Ok(None),
        }
    }

    /// Read every decodable `(key, embedding)` pair from the `VECTORS`
    /// table. Corrupt rows are skipped with a `tracing::warn!` — this
    /// method backs the startup HNSW rebuild in `AgentMemory::new`, which
    /// must never abort because of one bad row.
    pub fn all_vectors(&self) -> Result<Vec<(String, Vec<f32>)>> {
        let rtxn = self.db_handle().begin_read()?;
        let table = rtxn.open_table(VECTORS)?;
        let mut vectors = Vec::new();
        for entry in table.iter()? {
            let (key_guard, val_guard) = entry?;
            let key = key_guard.value().to_string();
            match decode_vector(val_guard.value()) {
                Some(embedding) => vectors.push((key, embedding)),
                None => {
                    tracing::warn!(
                        key,
                        len = val_guard.value().len(),
                        "skipping undecodable VECTORS row during scan"
                    );
                }
            }
        }
        Ok(vectors)
    }

    /// List item keys in `ARCHIVE` whose `archived_at` is older than
    /// `cutoff`. Used by `consolidate.rs` to find candidates for
    /// [`hard_delete_item`][Self::hard_delete_item] once
    /// `ConsolidateOptions::archive_grace_days` has elapsed.
    /// spec-04: read the usage record for `key`, if one exists.
    ///
    /// Returns `Ok(None)` for an item that has never been read or surfaced —
    /// never a fabricated zero record, so a caller can distinguish "no usage"
    /// from "usage of zero".
    pub fn read_usage(&self, key: &str) -> Result<Option<crate::types::UsageRecord>> {
        let rtxn = self.db_handle().begin_read()?;
        let table = rtxn.open_table(USAGE)?;
        match table.get(key)? {
            Some(guard) => Ok(Some(bincode::deserialize(guard.value())?)),
            None => Ok(None),
        }
    }

    /// spec-06 R1: read a batch of usage records in ONE read transaction,
    /// index-aligned with `keys` — `None` for a key with no row, never a
    /// fabricated zero record. Mirrors [`get_items_batch`][Self::get_items_batch]
    /// so the query path (`retrieve_semantic`) and the archival path
    /// (`consolidate` Step 3) each pay exactly one extra read txn per pass
    /// instead of one `read_usage` per candidate.
    pub fn read_usage_batch(
        &self,
        keys: &[String],
    ) -> Result<Vec<Option<crate::types::UsageRecord>>> {
        let rtxn = self.db_handle().begin_read()?;
        let table = rtxn.open_table(USAGE)?;
        let mut results = Vec::with_capacity(keys.len());
        for key in keys {
            match table.get(key.as_str())? {
                Some(guard) => results.push(Some(bincode::deserialize(guard.value())?)),
                None => results.push(None),
            }
        }
        Ok(results)
    }

    /// spec-04: write a batch of usage records in ONE write transaction.
    ///
    /// Batched because the read path must not pay a store write per query; the
    /// caller accumulates deltas in memory and flushes them here.
    pub fn write_usage_batch(&self, records: &[(String, crate::types::UsageRecord)]) -> Result<()> {
        match self.write_usage_batch_once(records) {
            Ok(()) => Ok(()),
            Err(error) => {
                self.heal(error)?;
                self.write_usage_batch_once(records)
            }
        }
    }

    fn write_usage_batch_once(
        &self,
        records: &[(String, crate::types::UsageRecord)],
    ) -> Result<()> {
        if records.is_empty() {
            return Ok(());
        }
        let wtxn = self.db_handle().begin_write()?;
        {
            let mut table = wtxn.open_table(USAGE)?;
            for (key, rec) in records {
                let bytes = bincode::serialize(rec)?;
                table.insert(key.as_str(), bytes.as_slice())?;
            }
        }
        wtxn.commit()?;
        Ok(())
    }

    /// spec-08 R6: read one archived body, with its `archived_at` timestamp,
    /// in one read transaction. `ArchiveEnvelope` stays private — this is the
    /// only accessor to its `item` field (archive_census already exposed its
    /// timestamp; this is the first accessor for the body itself).
    pub fn get_archived(&self, key: &str) -> Result<Option<(MemoryItem, DateTime<Utc>)>> {
        let rtxn = self.db_handle().begin_read()?;
        let table = rtxn.open_table(ARCHIVE)?;
        match table.get(key)? {
            Some(guard) => {
                let envelope: ArchiveEnvelope = bincode::deserialize(guard.value())?;
                Ok(Some((envelope.item, envelope.archived_at)))
            }
            None => Ok(None),
        }
    }

    /// spec-08 R6: conditionally hard-delete an archived body, in **one**
    /// write transaction that both checks liveness and (if safe) deletes.
    ///
    /// This is the whole point, not an optimisation: `redb` is single-writer,
    /// so doing the `ITEMS` liveness check and the `ARCHIVE`/`VECTORS`/
    /// `PENDING_VECTORS` removal inside the SAME transaction serialises this
    /// call against `store_insight`'s write transaction — there is no window
    /// in which `key` could become live between the check and the delete
    /// (corrected #5). If `ITEMS` contains `key`, this returns
    /// `LiveKeyPresent` and writes nothing at all.
    ///
    /// `hard_delete_item` (unconditional) is left as-is for any caller that
    /// still names it directly, but after this spec has no production caller
    /// — see `AgentMemory::run_eviction`, the only path permitted to
    /// permanently delete.
    pub fn hard_delete_archived_unless_live(&self, key: &str) -> Result<ConditionalDelete> {
        match self.hard_delete_archived_once(key) {
            Ok(v) => Ok(v),
            Err(error) => {
                self.heal(error)?;
                self.hard_delete_archived_once(key)
            }
        }
    }

    fn hard_delete_archived_once(&self, key: &str) -> Result<ConditionalDelete> {
        let wtxn = self.db_handle().begin_write()?;
        let outcome;
        {
            let items_table = wtxn.open_table(ITEMS)?;
            if items_table.get(key)?.is_some() {
                outcome = ConditionalDelete::LiveKeyPresent;
            } else {
                let mut archive_table = wtxn.open_table(ARCHIVE)?;
                if archive_table.get(key)?.is_none() {
                    outcome = ConditionalDelete::NotArchived;
                } else {
                    archive_table.remove(key)?;
                    let mut vectors_table = wtxn.open_table(VECTORS)?;
                    vectors_table.remove(key)?;
                    let mut pending_table = wtxn.open_table(PENDING_VECTORS)?;
                    pending_table.remove(key)?;
                    outcome = ConditionalDelete::Deleted;
                }
            }
        }
        wtxn.commit()?;
        Ok(outcome)
    }

    pub fn list_archived_older_than(&self, cutoff: DateTime<Utc>) -> Result<Vec<String>> {
        let rtxn = self.db_handle().begin_read()?;
        let table = rtxn.open_table(ARCHIVE)?;
        let mut keys = Vec::new();
        for entry in table.iter()? {
            let (key_guard, val_guard) = entry?;
            let envelope: ArchiveEnvelope = bincode::deserialize(val_guard.value())?;
            if envelope.archived_at < cutoff {
                keys.push(key_guard.value().to_string());
            }
        }
        Ok(keys)
    }

    /// Test-only instrumentation: get the count of `list_all_keys()` calls.
    #[cfg(test)]
    pub fn list_all_keys_call_count(&self) -> usize {
        self.list_all_keys_call_count.load(Ordering::Relaxed)
    }

    /// Production observability (register C77): process-lifetime count of
    /// archive-overwrite events — how many times `archive_item` found (and
    /// wrote over) a body already sitting in `ARCHIVE` for the same key.
    ///
    /// Unlike `list_all_keys_call_count`/`get_item_call_count` above, this
    /// accessor is NOT `#[cfg(test)]`-gated: the consolidation pipeline reads
    /// it every run (see `ConsolidationReport::archive_overwrites`) so the
    /// count is visible outside of tests.
    pub fn archive_overwrite_count(&self) -> usize {
        self.archive_overwrite_count.load(Ordering::Relaxed)
    }

    /// Census of the `ARCHIVE` table. **Read-only.**
    ///
    /// Why this exists (register C77): `archive_item` writes `ARCHIVE[key]` with
    /// `insert`, so a key that is archived, restored live, and archived again
    /// **replaces** its first envelope — the earlier archived body is gone with
    /// no counter, no log line, and no `Step 4`. Whether that has ever happened
    /// was **unmeasurable** before this method: `ArchiveEnvelope` is private and
    /// there was no accessor for its timestamp, so nothing could report how many
    /// rows the table holds, how old they are, or how many keys sit in BOTH
    /// `ITEMS` and `ARCHIVE` (the precondition for an overwrite).
    ///
    /// Counts `live_and_archived` rather than claiming to detect data loss: a key
    /// in both tables today is consistent with an overwrite, but also with a
    /// restore-in-progress, so it is a **lower bound on the exposure**, which is
    /// exactly what spec-08's E0 asks for and no more than the evidence supports.
    pub fn archive_census(&self) -> Result<ArchiveCensus> {
        let rtxn = self.db_handle().begin_read()?;
        let archive_table = rtxn.open_table(ARCHIVE)?;
        let items_table = rtxn.open_table(ITEMS)?;

        let mut rows: usize = 0;
        let mut live_and_archived: usize = 0;
        let mut oldest: Option<DateTime<Utc>> = None;
        let mut newest: Option<DateTime<Utc>> = None;
        let mut per_date: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        let mut unreadable: usize = 0;
        let mut overwrite_suspects: usize = 0;

        for entry in archive_table.iter()? {
            let (key_guard, val_guard) = entry?;
            let key = key_guard.value().to_string();
            rows += 1;

            // An envelope that will not deserialize is counted, not skipped:
            // silently ignoring it would understate the table.
            let env: Option<ArchiveEnvelope> =
                match bincode::deserialize::<ArchiveEnvelope>(val_guard.value()) {
                    Ok(env) => {
                        let day = env.archived_at.format("%Y-%m-%d").to_string();
                        *per_date.entry(day).or_insert(0) += 1;
                        if oldest.is_none_or(|o| env.archived_at < o) {
                            oldest = Some(env.archived_at);
                        }
                        if newest.is_none_or(|n| env.archived_at > n) {
                            newest = Some(env.archived_at);
                        }
                        Some(env)
                    }
                    Err(_) => {
                        unreadable += 1;
                        None
                    }
                };

            if let Some(live_guard) = items_table.get(key.as_str())? {
                live_and_archived += 1;

                // Register C77 (retroactive signal): a matching timestamp
                // between the live item and the archived envelope's item is
                // a SUSPECT signature, not proof — see the `overwrite_suspects`
                // field doc for both readings. Only evaluated when the
                // envelope itself deserialized.
                if let Some(env) = &env
                    && let Ok(live_item) = bincode::deserialize::<MemoryItem>(live_guard.value())
                    && live_item.metadata.timestamp == env.item.metadata.timestamp
                {
                    overwrite_suspects += 1;
                }
            }
        }

        Ok(ArchiveCensus {
            rows,
            unreadable,
            live_and_archived,
            overwrite_suspects,
            oldest_archived_at: oldest,
            newest_archived_at: newest,
            per_date,
        })
    }

    /// Test-only instrumentation: get the count of `get_item()` calls.
    #[cfg(test)]
    pub fn get_item_call_count(&self) -> usize {
        self.get_item_call_count.load(Ordering::Relaxed)
    }

    /// Test-only fault injection (register C67): make the next `n` calls to
    /// `store_item` / `store_item_with_vector` fail with an `Io` error.
    ///
    /// This is what lets a test prove that a consolidation counter *reacts* to
    /// a failed write. Asserting `counter == 0` proves nothing — the counter
    /// could be unreachable. Arming the failure, then asserting the counter
    /// moved, is the difference between a control and a decoration.
    #[cfg(test)]
    pub fn fail_next_store_item_calls(&self, n: usize) {
        self.fail_next_store_item_calls.store(n, Ordering::Relaxed);
    }

    /// Test-only instrumentation: reset all call counters.
    #[cfg(test)]
    pub fn reset_call_counts(&self) {
        self.list_all_keys_call_count.store(0, Ordering::Relaxed);
        self.get_item_call_count.store(0, Ordering::Relaxed);
    }

    /// Catalog: collect all keys accessible to a topic and fetch their items.
    /// Items are from: TOPIC_INDEX[topic] + GLOBAL_KEYS + SHARED_INDEX[topic].
    /// Each item is fetched from ITEMS, deduped, and sorted by importance descending.
    pub fn catalog(&self, topic: &str) -> Result<Vec<MemoryItem>> {
        let rtxn = self.db_handle().begin_read()?;

        // Collect keys from TOPIC_INDEX
        let mut all_keys = Vec::new();
        let topic_table = rtxn.open_multimap_table(TOPIC_INDEX)?;
        for entry in topic_table.get(topic)? {
            all_keys.push(entry?.value().to_string());
        }

        // Collect keys from GLOBAL_KEYS
        let global_table = rtxn.open_table(GLOBAL_KEYS)?;
        for entry in global_table.iter()? {
            let (key_guard, _) = entry?;
            all_keys.push(key_guard.value().to_string());
        }

        // Collect keys from SHARED_INDEX
        let shared_table = rtxn.open_multimap_table(SHARED_INDEX)?;
        for entry in shared_table.get(topic)? {
            all_keys.push(entry?.value().to_string());
        }

        // Dedup
        all_keys.sort();
        all_keys.dedup();

        // Fetch all items
        let items_table = rtxn.open_table(ITEMS)?;
        let mut items = Vec::new();
        for key in all_keys {
            if let Some(guard) = items_table.get(key.as_str())?
                && let Ok(item) = bincode::deserialize::<MemoryItem>(guard.value())
            {
                items.push(item);
            }
        }

        Ok(items)
    }

    /// Upsert: insert or enrich a memory item.
    /// If key exists: merge content (append new lines), merge tags (union),
    /// maximize importance. If absent: insert as new.
    /// Returns Ok((outcome: "created" or "enriched", embedding: raw bytes))
    /// so AgentMemory can re-index after upsert.
    pub fn upsert_insight(&self, item: &MemoryItem) -> Result<(String, Option<Vec<u8>>)> {
        match self.upsert_insight_once(item) {
            Ok(v) => Ok(v),
            Err(error) => {
                self.heal(error)?;
                self.upsert_insight_once(item)
            }
        }
    }

    fn upsert_insight_once(&self, item: &MemoryItem) -> Result<(String, Option<Vec<u8>>)> {
        let wtxn = self.db_handle().begin_write()?;
        let result = {
            let mut items_table = wtxn.open_table(ITEMS)?;
            let mut topic_table = wtxn.open_multimap_table(TOPIC_INDEX)?;
            let mut global_table = wtxn.open_table(GLOBAL_KEYS)?;
            let mut shared_table = wtxn.open_multimap_table(SHARED_INDEX)?;
            let mut tag_table = wtxn.open_multimap_table(TAG_INDEX)?;

            // Check if key already exists
            let maybe_old: Option<MemoryItem> = match items_table.get(item.key.as_str())? {
                Some(guard) => Some(bincode::deserialize(guard.value())?),
                None => None,
            };

            match maybe_old {
                None => {
                    // New item: insert normally
                    let bytes = bincode::serialize(item)?;
                    items_table.insert(item.key.as_str(), bytes.as_slice())?;

                    // Index by provenance topic
                    topic_table.insert(item.metadata.topic.as_str(), item.key.as_str())?;

                    // Index by scope
                    match &item.metadata.scope {
                        MemoryScope::Topic(t) if t != &item.metadata.topic => {
                            topic_table.insert(t.as_str(), item.key.as_str())?;
                        }
                        MemoryScope::Topic(_) => {}
                        MemoryScope::Global => {
                            global_table.insert(item.key.as_str(), ())?;
                        }
                        MemoryScope::Shared(topics) => {
                            for t in topics {
                                shared_table.insert(t.as_str(), item.key.as_str())?;
                            }
                        }
                    }

                    // Index every tag
                    for tag in &item.metadata.tags {
                        tag_table.insert(tag.as_str(), item.key.as_str())?;
                    }

                    Ok("created".to_string())
                }
                Some(old) => {
                    // Enriched: merge and re-insert
                    // (AgentMemory handles embedding; we just update metadata)
                    let merged_importance = old.metadata.importance.max(item.metadata.importance);

                    // Remove old index entries
                    remove_item_index_entries(
                        &old,
                        &mut topic_table,
                        &mut global_table,
                        &mut shared_table,
                        &mut tag_table,
                    )?;

                    // Build merged metadata with updated tags
                    let mut merged_tags = old.metadata.tags.clone();
                    for tag in &item.metadata.tags {
                        if !merged_tags.contains(tag) {
                            merged_tags.push(tag.clone());
                        }
                    }

                    // Merged metadata keeps the old scope (upsert does not change scope)
                    let merged_metadata = Metadata {
                        topic: old.metadata.topic,
                        related_topics: old.metadata.related_topics,
                        tags: merged_tags,
                        scope: old.metadata.scope,
                        timestamp: Utc::now(),
                        importance: merged_importance,
                    };

                    // Re-insert with merged content and metadata
                    let merged_item = MemoryItem {
                        key: item.key.clone(),
                        content: item.content.clone(),
                        metadata: merged_metadata,
                    };
                    let bytes = bincode::serialize(&merged_item)?;
                    items_table.insert(item.key.as_str(), bytes.as_slice())?;

                    // Re-index by provenance topic
                    topic_table.insert(
                        merged_item.metadata.topic.as_str(),
                        merged_item.key.as_str(),
                    )?;

                    // Re-index by scope
                    match &merged_item.metadata.scope {
                        MemoryScope::Topic(t) if t != &merged_item.metadata.topic => {
                            topic_table.insert(t.as_str(), merged_item.key.as_str())?;
                        }
                        MemoryScope::Topic(_) => {}
                        MemoryScope::Global => {
                            global_table.insert(merged_item.key.as_str(), ())?;
                        }
                        MemoryScope::Shared(topics) => {
                            for t in topics {
                                shared_table.insert(t.as_str(), merged_item.key.as_str())?;
                            }
                        }
                    }

                    // Re-index every merged tag
                    for tag in &merged_item.metadata.tags {
                        tag_table.insert(tag.as_str(), merged_item.key.as_str())?;
                    }

                    Ok("enriched".to_string())
                }
            }
        };
        wtxn.commit()?;
        result.map(|outcome| (outcome, None))
    }
}

/// Encode an embedding as raw little-endian `f32` bytes (the `VECTORS`
/// table value format — see [`RedbStore::store_vector`]).
fn encode_vector(embedding: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(embedding.len() * 4);
    for value in embedding {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

/// Decode raw little-endian `f32` bytes back into an embedding.
///
/// Returns `None` when `bytes.len()` is not a multiple of 4 — the only
/// structural corruption this fixed encoding can detect. Dimension
/// validation against `MemoryConfig::embedding_dim` happens at the
/// `AgentMemory::new` rebuild site, which knows the expected dimension.
fn decode_vector(bytes: &[u8]) -> Option<Vec<f32>> {
    if !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut embedding = Vec::with_capacity(bytes.len() / 4);
    for chunk in bytes.as_chunks::<4>().0 {
        // as_chunks::<4>() yields &[u8; 4] directly (len already proven a
        // multiple of 4 above), so no try_into is needed.
        embedding.push(f32::from_le_bytes(*chunk));
    }
    Some(embedding)
}

/// Remove all index entries that belong to `item` from the provided open
/// table handles. Called from both `store_item` (before re-inserting) and
/// `archive_item`.
fn remove_item_index_entries(
    item: &MemoryItem,
    topic_table: &mut redb::MultimapTable<'_, &str, &str>,
    global_table: &mut redb::Table<'_, &str, ()>,
    shared_table: &mut redb::MultimapTable<'_, &str, &str>,
    tag_table: &mut redb::MultimapTable<'_, &str, &str>,
) -> Result<()> {
    // Remove provenance-topic index entry.
    topic_table.remove(item.metadata.topic.as_str(), item.key.as_str())?;

    // Remove scope-specific index entries.
    match &item.metadata.scope {
        MemoryScope::Topic(t) if t != &item.metadata.topic => {
            topic_table.remove(t.as_str(), item.key.as_str())?;
        }
        MemoryScope::Topic(_) => {}
        MemoryScope::Global => {
            global_table.remove(item.key.as_str())?;
        }
        MemoryScope::Shared(topics) => {
            for t in topics {
                shared_table.remove(t.as_str(), item.key.as_str())?;
            }
        }
    }

    // Remove tag index entries.
    for tag in &item.metadata.tags {
        tag_table.remove(tag.as_str(), item.key.as_str())?;
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// The entity graph (spec-12). These live here rather than in
// `entity_graph_io.rs` because `RedbStore`'s database handle is private:
// reaching it from another module would mean widening that field's visibility
// for no benefit outside this feature. The types and the cache reader stay in
// `entity_graph_io`; only the store-facing half is here.
//
// Everything below is behind the `entity-graph` feature, so the default build
// compiles none of it and existing behaviour is unchanged.
// ---------------------------------------------------------------------------
#[cfg(feature = "entity-graph")]
impl RedbStore {
    /// Materialise the entity graph, REPLACING whatever was there.
    ///
    /// Idempotent by construction: every graph table is cleared inside the same
    /// write transaction that refills it, so re-running as extraction
    /// progresses cannot double-count, and an interrupted write cannot leave a
    /// half-graph. Returns the counts read back in that same transaction.
    pub fn replace_entity_graph(
        &self,
        entities: &[crate::entity_graph::EntityRecord],
        relations: &[crate::entity_graph::RelationRecord],
    ) -> Result<crate::entity_graph_io::GraphCounts> {
        match self.replace_entity_graph_once(entities, relations) {
            Ok(v) => Ok(v),
            Err(error) => {
                self.heal(error)?;
                self.replace_entity_graph_once(entities, relations)
            }
        }
    }

    fn replace_entity_graph_once(
        &self,
        entities: &[crate::entity_graph::EntityRecord],
        relations: &[crate::entity_graph::RelationRecord],
    ) -> Result<crate::entity_graph_io::GraphCounts> {
        use crate::entity_graph::{
            EntityRecord, RELATION_KIND_CALLS, RELATION_KIND_CASE_OF, RELATION_KIND_CONTAINS,
            RELATION_KIND_IMPORTS, RelationRecord,
        };
        use crate::store::schema;

        // A corpus load REPLACES the corpus graph only (DEF-024, 2026-12-16): the code rows
        // (`CODE_*` entities and the relations the code index wrote) are a different graph that
        // shares the tables, and wiping them here deleted the code graph and the `mentions`
        // bridge on every `amem entity-graph load`. The code relations are those with a code
        // kind; `mentions` is rebuilt at the end of this transaction so it never points at an
        // entity this load removed.
        let keep_kind = |kind: &str| {
            matches!(
                kind,
                RELATION_KIND_CALLS
                    | RELATION_KIND_CASE_OF
                    | RELATION_KIND_CONTAINS
                    | RELATION_KIND_IMPORTS
            )
        };
        let wtx = self.db_handle().begin_write()?;
        let mut counts = crate::entity_graph_io::GraphCounts::default();
        {
            let mut et = wtx.open_table(schema::ENTITY)?;
            let mut ib = wtx.open_multimap_table(schema::ENTITY_BY_ITEM)?;
            let mut rt = wtx.open_table(schema::RELATION)?;
            let mut re = wtx.open_multimap_table(schema::RELATION_BY_ENTITY)?;

            // 1. Remove the corpus entities, and their ENTITY_BY_ITEM rows with them. A code entity
            //    (`CODE_*`) stays.
            let mut doomed_entities: Vec<(String, Vec<String>)> = Vec::new();
            for row in et.iter()? {
                let (k, v) = row?;
                let keep = match bincode::deserialize::<EntityRecord>(v.value()) {
                    Ok(e) => e.entity_type.starts_with("CODE_"),
                    Err(_) => false,
                };
                if !keep {
                    let items = match bincode::deserialize::<EntityRecord>(v.value()) {
                        Ok(e) => e.items,
                        Err(_) => Vec::new(),
                    };
                    doomed_entities.push((k.value().to_string(), items));
                }
            }
            for (key, items) in &doomed_entities {
                let _ = et.remove(key.as_str());
                for item in items {
                    let _ = ib.remove(item.as_str(), key.as_str());
                }
            }

            // 2. Remove the non-code relations (and their RELATION_BY_ENTITY rows). `related` is the
            //    corpus relation; `mentions` is dropped here and rebuilt below.
            let mut doomed_relations: Vec<(String, String, String)> = Vec::new();
            for row in rt.iter()? {
                let (k, v) = row?;
                let keep = match bincode::deserialize::<RelationRecord>(v.value()) {
                    Ok(r) => keep_kind(&r.kind),
                    Err(_) => false,
                };
                if !keep {
                    let (src, tgt) = match bincode::deserialize::<RelationRecord>(v.value()) {
                        Ok(r) => (r.source, r.target),
                        Err(_) => (String::new(), String::new()),
                    };
                    doomed_relations.push((k.value().to_string(), src, tgt));
                }
            }
            for (id, src, tgt) in &doomed_relations {
                let _ = rt.remove(id.as_str());
                if !src.is_empty() {
                    let _ = re.remove(src.as_str(), id.as_str());
                }
                if !tgt.is_empty() {
                    let _ = re.remove(tgt.as_str(), id.as_str());
                }
            }

            // 3. Insert the corpus graph.
            for e in entities {
                let key = crate::entity_graph::graph_key(&e.name);
                et.insert(key.as_str(), bincode::serialize(e)?.as_slice())?;
                counts.entities += 1;
                for item in &e.items {
                    ib.insert(item.as_str(), key.as_str())?;
                }
            }
            for r in relations {
                let id = RelationRecord::edge_id(&r.source, &r.target, &r.description, &r.kind);
                rt.insert(id.as_str(), bincode::serialize(r)?.as_slice())?;
                re.insert(r.source.as_str(), id.as_str())?;
                re.insert(r.target.as_str(), id.as_str())?;
                counts.relations += 1;
            }

            // 4. Rebuild the `mentions` bridge against the CODE_SYMBOL entities that are still here.
            //    Only when the code-index feature compiled `code_index` in (the bridge is made of code
            //    relations; a build without the feature has no CODE_SYMBOL entities to point at).
            #[cfg(feature = "code-index")]
            {
                // 4. Rebuild the `mentions` bridge against the CODE_SYMBOL entities that are still here.
                let mut code_symbols: Vec<EntityRecord> = Vec::new();
                for row in et.iter()? {
                    let (_, v) = row?;
                    if let Ok(e) = bincode::deserialize::<EntityRecord>(v.value())
                        && e.entity_type == "CODE_SYMBOL"
                    {
                        code_symbols.push(e);
                    }
                }
                let bridge = crate::code_index::mentions_for(entities, &code_symbols);
                for r in &bridge {
                    let id = RelationRecord::edge_id(&r.source, &r.target, &r.description, &r.kind);
                    rt.insert(id.as_str(), bincode::serialize(r)?.as_slice())?;
                    re.insert(r.source.as_str(), id.as_str())?;
                    re.insert(r.target.as_str(), id.as_str())?;
                }
            }
        }
        wtx.commit()?;
        Ok(counts)
    }

    /// Read the whole entity graph out of the tables.
    ///
    /// Used by the reader, which works as a pure function over records so its
    /// ranking and determinism are testable without a store. For this corpus
    /// size a full read is far cheaper than a per-query index would be, and it
    /// keeps the reader free of I/O.
    pub fn dump_entity_graph(
        &self,
    ) -> Result<(
        Vec<crate::entity_graph::EntityRecord>,
        Vec<crate::entity_graph::RelationRecord>,
    )> {
        use crate::entity_graph::EntityRecord;
        use crate::entity_graph::RelationRecord;
        use crate::store::schema;

        let rtx = self.db_handle().begin_read()?;
        let mut entities: Vec<EntityRecord> = Vec::new();
        if let Ok(t) = rtx.open_table(schema::ENTITY) {
            for row in t.iter()? {
                let (_, v) = row?;
                entities.push(bincode::deserialize(v.value())?);
            }
        }
        let mut relations: Vec<RelationRecord> = Vec::new();
        if let Ok(t) = rtx.open_table(schema::RELATION) {
            for row in t.iter()? {
                let (_, v) = row?;
                relations.push(Self::deserialize_relation(v.value())?);
            }
        }
        Ok((entities, relations))
    }

    /// Read one `RELATION` row, tolerating a row written before `kind` existed (spec-33).
    ///
    /// `bincode` is positional: a row serialised from the five-field `RelationRecord` cannot be read as the
    /// six-field one, and a corpus graph built yesterday would refuse to load — an upgrade that breaks the
    /// store it is meant to open. The legacy shape is read through a five-field mirror and the kind becomes
    /// `related`, which is what it was.
    fn deserialize_relation(bytes: &[u8]) -> Result<crate::entity_graph::RelationRecord> {
        use crate::entity_graph::RelationRecord;
        if let Ok(r) = bincode::deserialize::<RelationRecord>(bytes) {
            return Ok(r);
        }
        #[derive(serde::Deserialize)]
        struct LegacyRelation {
            source: String,
            target: String,
            description: String,
            strength: f64,
            items: Vec<String>,
        }
        let l: LegacyRelation = bincode::deserialize(bytes)?;
        Ok(RelationRecord {
            source: l.source,
            target: l.target,
            description: l.description,
            kind: crate::entity_graph::RELATION_KIND_RELATED.to_string(),
            strength: l.strength,
            items: l.items,
        })
    }

    /// `amem entity-graph status` (spec-12 R5): counts PLUS corpus coverage,
    /// all read from the tables. `items_with_entity` is the union of every
    /// entity's `items` field (each entity already carries the item keys it
    /// was extracted from); `items_total` is the live `ITEMS` row count —
    /// the same source `list_all_keys` reads, so coverage is measured
    /// against the corpus the service actually serves, not a cache file.
    pub fn entity_graph_status(&self) -> Result<crate::entity_graph_io::EntityGraphStatus> {
        use std::collections::HashSet;

        let (entities, _relations) = self.dump_entity_graph()?;
        let isolated_entities = entities.iter().filter(|e| e.relation_degree == 0).count();
        let items_with_entity: HashSet<&str> = entities
            .iter()
            .flat_map(|e| e.items.iter().map(|s| s.as_str()))
            .collect();
        let counts = self.entity_graph_counts()?;
        let items_total = self.list_all_keys()?.len();
        Ok(crate::entity_graph_io::EntityGraphStatus {
            entities: counts.entities,
            relations: counts.relations,
            isolated_entities,
            items_with_entity: items_with_entity.len(),
            items_total,
        })
    }

    // ------------------------------------------------------------------------------------------
    // Code graph (spec-33). Files, symbols and typed relations indexed from a codebase, kept in
    // the SAME ENTITY/RELATION tables as the corpus graph so any session answers from one place.
    // ------------------------------------------------------------------------------------------

    /// The composite `CODE_FILES` key: `repo\0path` (F5, 2026-12-15).
    ///
    /// Keyed WITHOUT the repo, two repos with the same relative path (`crates/core/src/lib.rs`) shared one row, and
    /// indexing repo B overwrote repo A's facts; the same path in two codebases collided in the graph too. The NUL
    /// separator cannot appear in a path, so `repo\0path` is unambiguous and a prefix scan isolates one repo.
    pub fn code_file_key(repo: &str, path: &str) -> String {
        format!("{repo}\0{path}")
    }

    /// Every indexed file's state for ONE repo, by repo-relative path.
    /// OPS-020: every relation whose `source` or `target` is not an entity key in the store, as
    /// `(kind, source, target)` — the stored graph's own integrity check (nothing else looked at this:
    /// the only dangling counter lived in the corpus builder, not in the store).
    pub fn dangling_relations(&self) -> Result<Vec<(String, String, String)>> {
        use crate::entity_graph::RelationRecord;
        use crate::store::schema;
        let rtx = self.db_handle().begin_read()?;
        let et = rtx.open_table(schema::ENTITY)?;
        let rt = rtx.open_table(schema::RELATION)?;
        let mut out = Vec::new();
        for row in rt.iter()? {
            let (_, v) = row?;
            let Ok(rec) = bincode::deserialize::<RelationRecord>(v.value()) else {
                out.push(("undecodable".to_string(), String::new(), String::new()));
                continue;
            };
            let src_ok = et.get(rec.source.as_str())?.is_some();
            let tgt_ok = et.get(rec.target.as_str())?.is_some();
            if !src_ok || !tgt_ok {
                out.push((rec.kind, rec.source, rec.target));
            }
        }
        Ok(out)
    }

    /// Rebuild the `mentions` bridge from the store as it is now: every corpus entity whose normalised name
    /// equals the last path segment of a CODE_SYMBOL gets a `mentions` edge. The server calls this after a
    /// code-index apply; the local `amem index --data-dir` path has no memory layer, so it calls it here.
    #[cfg(feature = "code-index")]
    pub fn rebuild_mentions(&self) -> Result<usize> {
        let (entities, _relations) = self.dump_entity_graph()?;
        let code_symbols: Vec<crate::entity_graph::EntityRecord> = entities
            .iter()
            .filter(|e| e.entity_type == "CODE_SYMBOL")
            .cloned()
            .collect();
        let corpus: Vec<crate::entity_graph::EntityRecord> = entities
            .iter()
            .filter(|e| !e.entity_type.starts_with("CODE_"))
            .cloned()
            .collect();
        let edges = crate::code_index::mentions_for(&corpus, &code_symbols);
        self.replace_mentions(&edges)
    }

    /// Delete every code row this repo owns: its `CODE_*` entities, every relation touching one of them,
    /// and its `CODE_FILES` states. Used to repair a store whose ownership was lost (a state that could not
    /// be read put every row it owned out of reach of the delta write, 2026-12-16). Returns rows removed.
    #[cfg(feature = "code-index")]
    pub fn purge_code_repo(&self, repo: &str) -> Result<usize> {
        use crate::entity_graph::{EntityRecord, RELATION_KIND_CALLS};
        use crate::store::schema;
        use redb::ReadableMultimapTable;
        let wtx = self.db_handle().begin_write()?;
        let mut removed = 0usize;
        {
            let mut et = wtx.open_table(schema::ENTITY)?;
            let mut rt = wtx.open_table(schema::RELATION)?;
            let mut re = wtx.open_multimap_table(schema::RELATION_BY_ENTITY)?;
            let mut cf = wtx.open_table(schema::CODE_FILES)?;
            let mut eti = wtx.open_multimap_table(schema::ENTITY_BY_ITEM)?;
            let prefix = format!("{repo}:");
            let mut keys: Vec<String> = Vec::new();
            for row in et.iter()? {
                let (k, v) = row?;
                let Ok(e) = bincode::deserialize::<EntityRecord>(v.value()) else {
                    if k.value().starts_with(&prefix) {
                        keys.push(k.value().to_string());
                    }
                    continue;
                };
                if e.entity_type.starts_with("CODE_") && e.name.starts_with(&prefix) {
                    keys.push(k.value().to_string());
                }
            }
            let _ = RELATION_KIND_CALLS;
            let mut rel_ids: Vec<String> = Vec::new();
            for key in &keys {
                for id in re.get(key.as_str())? {
                    rel_ids.push(id?.value().to_string());
                }
            }
            rel_ids.sort();
            rel_ids.dedup();
            for id in &rel_ids {
                if let Ok(Some(v)) = rt.remove(id.as_str())
                    && let Ok(rec) =
                        bincode::deserialize::<crate::entity_graph::RelationRecord>(v.value())
                {
                    let _ = re.remove(rec.source.as_str(), id.as_str());
                    let _ = re.remove(rec.target.as_str(), id.as_str());
                    removed += 1;
                }
            }
            for key in &keys {
                if let Some(v) = et.remove(key.as_str())?
                    && let Ok(e) = bincode::deserialize::<EntityRecord>(v.value())
                {
                    for item in &e.items {
                        let _ = eti.remove(item.as_str(), key.as_str());
                    }
                    removed += 1;
                }
            }
            let file_prefix = format!("{repo}\0");
            let mut dead: Vec<String> = Vec::new();
            for row in cf.iter()? {
                let (k, _) = row?;
                if k.value().starts_with(&file_prefix) {
                    dead.push(k.value().to_string());
                }
            }
            for k in dead {
                if cf.remove(k.as_str())?.is_some() {
                    removed += 1;
                }
            }
        }
        wtx.commit()?;
        Ok(removed)
    }

    #[cfg(feature = "code-index")]
    pub fn code_files_for_repo(
        &self,
        repo: &str,
    ) -> Result<std::collections::BTreeMap<String, crate::code_index::CodeFileState>> {
        use crate::store::schema;
        let rtx = self.db_handle().begin_read()?;
        let mut out = std::collections::BTreeMap::new();
        let prefix = format!("{repo}\0");
        if let Ok(t) = rtx.open_table(schema::CODE_FILES) {
            for row in t.iter()? {
                let (k, v) = row?;
                let key = k.value();
                let Some(rel) = key.strip_prefix(&prefix) else {
                    continue;
                };
                let state = crate::code_index::decode_code_file_state(v.value())?;
                out.insert(rel.to_string(), state);
            }
        }
        Ok(out)
    }

    /// O5 (Opus full-codebase review 2026-12-16): the digest of the repo's last applied file tree
    /// `(path, sha256, extractor)` list, kept in the META table so a no-op remote POST can return
    /// before the CODE_FILES scan, decode and graph build.
    pub fn code_repo_digest(&self, repo: &str) -> Result<Option<String>> {
        use crate::store::schema;
        let rtxn = self.db_handle().begin_read()?;
        let meta = rtxn.open_table(schema::META)?;
        let key = format!("code_digest/{repo}");
        Ok(meta
            .get(key.as_str())?
            .map(|v| String::from_utf8_lossy(v.value()).into_owned()))
    }

    /// Store the repo's tree digest (see [`Self::code_repo_digest`]).
    pub fn set_code_repo_digest(&self, repo: &str, digest: &str) -> Result<()> {
        use crate::store::schema;
        let wtx = self.db_handle().begin_write()?;
        {
            let mut meta = wtx.open_table(schema::META)?;
            let key = format!("code_digest/{repo}");
            meta.insert(key.as_str(), digest.as_bytes())?;
        }
        wtx.commit()?;
        Ok(())
    }

    /// Apply a code-graph DELTA in one transaction (spec-33).
    ///
    /// The first version scanned `ENTITY` and `RELATION` for code-owned rows and rewrote them all; measured on
    /// `orki-ng` (316 files, 3 918 defs, 9 364 edges) that write cost **3.3 s** for a one-file edit, against a bar
    /// of 2 × 1 022 ms. This one deletes and inserts only the rows the caller says changed, so a one-file edit
    /// writes the delta and a no-file edit writes nothing (the caller skips the call entirely).
    ///
    /// **No `ITEMS` rows are written** (F7, 2026-12-15): an item written raw here would bypass every index and the
    /// vector table, and a `Global` item can surface in every topic's search — a ranking change nobody measured. The
    /// graph and `CODE_FILES` carry the code facts; `delete_items` still removes rows an earlier version wrote.
    ///
    /// `delete_entities` are normalised entity keys, `delete_relations` relation ids from `RelationRecord::edge_id`,
    /// `delete_items` item keys, `delete_files` repo-relative paths whose `CODE_FILES` row must go. The corpus graph
    /// — `related` edges and their entities — is never in any of these lists.
    #[allow(clippy::too_many_arguments)]
    #[cfg(feature = "code-index")]
    pub fn apply_code_graph_delta(
        &self,
        repo: &str,
        delete_entities: &[String],
        delete_relations: &[String],
        delete_items: &[String],
        delete_files: &[String],
        entities: &[crate::entity_graph::EntityRecord],
        relations: &[crate::entity_graph::RelationRecord],
        states: &std::collections::BTreeMap<String, crate::code_index::CodeFileState>,
    ) -> Result<()> {
        use crate::entity_graph::RelationRecord;
        use crate::store::schema;

        let wtx = self.db_handle().begin_write()?;
        {
            let mut et = wtx.open_table(schema::ENTITY)?;
            let mut ib = wtx.open_multimap_table(schema::ENTITY_BY_ITEM)?;
            for key in delete_entities {
                if let Ok(Some(old)) = et.remove(key.as_str())
                    && let Ok(rec) =
                        bincode::deserialize::<crate::entity_graph::EntityRecord>(old.value())
                {
                    for item in &rec.items {
                        let _ = ib.remove(item.as_str(), key.as_str());
                    }
                }
            }
            for e in entities {
                let key = crate::entity_graph::graph_key(&e.name);
                et.insert(key.as_str(), bincode::serialize(e)?.as_slice())?;
                for item in &e.items {
                    ib.insert(item.as_str(), key.as_str())?;
                }
            }
        }
        {
            let mut rt = wtx.open_table(schema::RELATION)?;
            let mut re = wtx.open_multimap_table(schema::RELATION_BY_ENTITY)?;
            for id in delete_relations {
                if let Ok(Some(old)) = rt.remove(id.as_str())
                    && let Ok(rec) =
                        bincode::deserialize::<crate::entity_graph::RelationRecord>(old.value())
                {
                    let _ = re.remove(rec.source.as_str(), id.as_str());
                    let _ = re.remove(rec.target.as_str(), id.as_str());
                }
            }
            for r in relations {
                let id = RelationRecord::edge_id(&r.source, &r.target, &r.description, &r.kind);
                rt.insert(id.as_str(), bincode::serialize(r)?.as_slice())?;
                re.insert(r.source.as_str(), id.as_str())?;
                re.insert(r.target.as_str(), id.as_str())?;
            }
        }
        if !delete_items.is_empty() {
            let mut it = wtx.open_table(schema::ITEMS)?;
            for key in delete_items {
                let _ = it.remove(key.as_str());
            }
        }
        {
            let mut cf = wtx.open_table(schema::CODE_FILES)?;
            for path in delete_files {
                let key = Self::code_file_key(repo, path);
                let _ = cf.remove(key.as_str());
            }
            for (path, state) in states {
                let key = Self::code_file_key(repo, path);
                cf.insert(
                    key.as_str(),
                    crate::code_index::encode_code_file_state(state)?.as_slice(),
                )?;
            }
        }
        wtx.commit()?;
        Ok(())
    }

    /// Replace every `mentions` edge in one transaction (NEED-010): the bridge from a corpus entity to the
    /// code symbol it names. Called after a code-index run; idempotent because the old set is deleted first.
    /// Returns the number of edges written.
    pub fn replace_mentions(&self, edges: &[crate::entity_graph::RelationRecord]) -> Result<usize> {
        use crate::entity_graph::{RELATION_KIND_MENTIONS, RelationRecord};
        use crate::store::schema;
        let wtx = self.db_handle().begin_write()?;
        {
            let mut rt = wtx.open_table(schema::RELATION)?;
            let mut re = wtx.open_multimap_table(schema::RELATION_BY_ENTITY)?;
            let mut doomed: Vec<(String, String, String)> = Vec::new();
            for row in rt.iter()? {
                let (k, v) = row?;
                if let Ok(rec) = bincode::deserialize::<RelationRecord>(v.value())
                    && rec.kind == RELATION_KIND_MENTIONS
                {
                    doomed.push((k.value().to_string(), rec.source, rec.target));
                }
            }
            for (id, source, target) in doomed {
                let _ = rt.remove(id.as_str());
                let _ = re.remove(source.as_str(), id.as_str());
                let _ = re.remove(target.as_str(), id.as_str());
            }
            for e in edges {
                let id = RelationRecord::edge_id(&e.source, &e.target, &e.description, &e.kind);
                rt.insert(id.as_str(), bincode::serialize(e)?.as_slice())?;
                re.insert(e.source.as_str(), id.as_str())?;
                re.insert(e.target.as_str(), id.as_str())?;
            }
        }
        wtx.commit()?;
        Ok(edges.len())
    }

    /// Read the entity graph's size straight from the tables.
    pub fn entity_graph_counts(&self) -> Result<crate::entity_graph_io::GraphCounts> {
        use crate::store::schema;
        let rtx = self.db_handle().begin_read()?;
        let entities = match rtx.open_table(schema::ENTITY) {
            Ok(t) => t.len().unwrap_or(0) as usize,
            Err(_) => 0,
        };
        let relations = match rtx.open_table(schema::RELATION) {
            Ok(t) => t.len().unwrap_or(0) as usize,
            Err(_) => 0,
        };
        Ok(crate::entity_graph_io::GraphCounts {
            entities,
            relations,
        })
    }

    /// The dual-level reader's data step: from a set of hit items, return the
    /// entities they mention plus one hop of relations around them.
    ///
    /// Deliberately NOT a query rewriter. It returns CONTEXT — typed entities
    /// with descriptions, and the relations between them — for a caller to add
    /// to an answer. The lexical lane failed its harm gate by appending terms to
    /// a BM25 query; nothing here touches the query.
    ///
    /// An empty or absent graph returns an empty expansion rather than an error:
    /// the reader must work with the feature half-built.
    pub fn expand_entity_graph(
        &self,
        item_keys: &[String],
        hop_limit: usize,
    ) -> Result<crate::entity_graph_io::Expansion> {
        use crate::entity_graph::EntityRecord;
        use crate::entity_graph::RelationRecord;
        use crate::entity_graph_io::Expansion;
        use crate::store::schema;
        use std::collections::HashSet;

        let keys = crate::entity_graph_io::dedup_keys(item_keys);
        let empty = || Expansion {
            seed_items: keys.clone(),
            ..Default::default()
        };

        let rtx = self.db_handle().begin_read()?;

        // 1. entities mentioned by the hit items.
        let mut seed: HashSet<String> = HashSet::new();
        {
            let ib = match rtx.open_multimap_table(schema::ENTITY_BY_ITEM) {
                Ok(t) => t,
                Err(_) => return Ok(empty()),
            };
            for k in &keys {
                if let Ok(vals) = ib.get(k.as_str()) {
                    for v in vals.flatten() {
                        seed.insert(v.value().to_string());
                    }
                }
            }
        }
        if seed.is_empty() {
            return Ok(empty());
        }

        // 2. relations attached to a seed entity, resolved to records. The
        //    endpoints of those relations are the one hop.
        let mut relations: Vec<RelationRecord> = Vec::new();
        let mut endpoints: HashSet<String> = HashSet::new();
        {
            let rt = match rtx.open_table(schema::RELATION) {
                Ok(t) => t,
                Err(_) => return Ok(empty()),
            };
            let re = match rtx.open_multimap_table(schema::RELATION_BY_ENTITY) {
                Ok(t) => t,
                Err(_) => return Ok(empty()),
            };
            let mut seen_ids: HashSet<String> = HashSet::new();
            for e in &seed {
                if let Ok(vals) = re.get(e.as_str()) {
                    for v in vals.flatten().take(hop_limit) {
                        let id = v.value().to_string();
                        if !seen_ids.insert(id.clone()) {
                            continue;
                        }
                        if let Ok(Some(bytes)) = rt.get(id.as_str()) {
                            let rel: RelationRecord = bincode::deserialize(bytes.value())?;
                            endpoints.insert(rel.source.clone());
                            endpoints.insert(rel.target.clone());
                            relations.push(rel);
                        }
                    }
                }
            }
        }

        // 3. resolve seed + endpoints to records, dropping (and counting)
        //    entities with no description: a hop that adds no knowledge is not
        //    worth taking, and silently keeping it is how the lexical lane's
        //    numbers looked meaningful while adding nothing.
        let mut wanted: HashSet<String> = seed.clone();
        wanted.extend(endpoints.iter().cloned());
        let mut entities: Vec<EntityRecord> = Vec::new();
        let mut undescribed_skipped = 0usize;
        {
            let et = match rtx.open_table(schema::ENTITY) {
                Ok(t) => t,
                Err(_) => return Ok(empty()),
            };
            for k in &wanted {
                if let Ok(Some(bytes)) = et.get(k.as_str()) {
                    let rec: EntityRecord = bincode::deserialize(bytes.value())?;
                    if rec.is_described() {
                        entities.push(rec);
                    } else {
                        undescribed_skipped += 1;
                    }
                }
            }
        }

        // Deterministic ordering: most-connected entities first, then name; for
        // relations, strongest first, then source. Determinism matters because
        // two runs over the same store must produce the same answer.
        entities.sort_by(|a, b| {
            b.relation_degree
                .cmp(&a.relation_degree)
                .then_with(|| a.name.cmp(&b.name))
        });
        relations.sort_by(|a, b| {
            b.strength
                .partial_cmp(&a.strength)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.source.cmp(&b.source))
                .then_with(|| a.target.cmp(&b.target))
        });

        Ok(Expansion {
            entities,
            relations,
            seed_items: keys,
            undescribed_skipped,
        })
    }
}
