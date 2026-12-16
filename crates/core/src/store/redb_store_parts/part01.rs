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
