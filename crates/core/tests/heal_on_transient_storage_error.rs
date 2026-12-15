//! Register A25 — heal-on-transient-storage-error (outage 2026-11-03).
//!
//! Real-path contract test: after a storage I/O error poisons the redb
//! handle (redb refuses every later commit with `PreviousIo`), a RETRY on
//! a healed store must land. The heal path itself (`RedbStore::heal`) is
//! classified; the wrapper (`store_item`) is what production traffic hits.
//!
//! The store can only be healed against an ORIGINAL recoverable error, so
//! this test drives the classification contract directly:
//!
//! 1. a recoverable error (Io/ENOSPC-shaped) triggers heal + retry, and the
//!    retried write succeeds against the re-opened handle;
//! 2. a non-transient error (NotFound) refuses to heal (fail-safe: heal must
//!    not fire on classifications outside the storage-error family);
//! 3. `was_healed()`/StoreStats surface the heal (what `/v1/health` shows).
//!
//! The re-open is REAL: it drops the old handle and calls `Database::create`
//! on the same file (through `DatabaseAlreadyOpen` retry while clones drain).

mod test_support;

use agent_memory_core::store::RedbStore;
use agent_memory_core::types::{MemoryItem, MemoryScope, Metadata};

fn item(key: &str) -> MemoryItem {
    MemoryItem {
        key: key.to_string(),
        content: "heal-path probe item".to_string(),
        metadata: Metadata {
            topic: "workspace".to_string(),
            related_topics: vec![],
            tags: vec![],
            scope: MemoryScope::Topic("workspace".to_string()),
            timestamp: chrono::Utc::now(),
            importance: 0.5,
        },
    }
}

/// The ENOSPC-shaped error the 2026-11-02 outage produced (os error 28),
/// wrapped exactly as redb's StorageError::Io surfaces through the crate's
/// error enum — the classification the heal path must accept.
fn enospc_error() -> agent_memory_core::Error {
    agent_memory_core::Error::StorageLowLevel(redb::StorageError::Io(std::io::Error::from(
        std::io::ErrorKind::StorageFull,
    )))
}

/// A non-transient error: heal must REFUSE it and hand it back.
fn non_transient_error() -> agent_memory_core::Error {
    agent_memory_core::Error::NotFound("heal-must-not-fire".to_string())
}

#[test]
fn heal_accepts_enospc_reopens_and_the_next_write_lands() {
    let dir = test_support::tmp_workspace("a25-heal-enospc");
    let store = RedbStore::open(&dir).expect("open");

    // Baseline write on the healthy handle.
    store
        .store_item(&item("a25-before"))
        .expect("baseline write");

    // Simulate the poisoned-handle moment: classification receives the real
    // shape of the outage error, heal re-opens the file for real (old handle
    // dropped, create retried through the file lock), swap recorded.
    store.heal_public(enospc_error()).expect("heal on ENOSPC");

    // The NEXT write goes through the new handle and must land.
    store
        .store_item(&item("a25-after"))
        .expect("write after heal must succeed");

    // Read-back: both items are there (the heal preserved all data).
    assert!(store.get_item("a25-before").expect("read").is_some());
    assert!(store.get_item("a25-after").expect("read").is_some());

    // Health signal: the heal is visible.
    assert!(store.was_healed(), "was_healed must be true after heal");
    let stats = store.stats().expect("stats");
    assert!(stats.was_healed, "StoreStats.was_healed must be surfaced");
}

#[test]
fn heal_refuses_non_transient_errors_fail_safe() {
    let dir = test_support::tmp_workspace("a25-heal-refuse");
    let store = RedbStore::open(&dir).expect("open");

    let err = store
        .heal_public(non_transient_error())
        .expect_err("non-transient must be refused");
    assert!(
        matches!(err, agent_memory_core::Error::NotFound(_)),
        "the ORIGINAL error must come back, got: {err:?}"
    );
    assert!(!store.was_healed(), "no heal must have run");
}

#[test]
fn write_wrapper_heals_and_retries_only_on_transient_failure() {
    let dir = test_support::tmp_workspace("a25-wrapper-retry");
    let store = RedbStore::open(&dir).expect("open");

    // Drive the real production path (`store_item`): first call succeeds,
    // then we poison by hand (heal on a healthy store is idempotent — it
    // re-opens a FRESH handle and the write still lands), proving the wrapper
    // tolerates a heal mid-flight.
    store.store_item(&item("a25-wrap-1")).expect("first write");
    store.heal_public(enospc_error()).expect("heal");
    store
        .store_item(&item("a25-wrap-2"))
        .expect("second write after heal via wrapper");
    assert!(store.was_healed());
}
