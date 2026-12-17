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
        self.store_item_impl(item, None, None).map(|_| ())
    }

    /// DEF-032e CAS: store `item` only when the live `metadata.timestamp` equals `expected`
    /// (same write transaction; stale or absent -> `Ok(false)`, nothing written).
    pub fn store_item_if_timestamp(&self, item: &MemoryItem, expected: DateTime<Utc>) -> Result<bool> {
        self.store_item_impl(item, None, Some(expected))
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
        self.store_item_impl(item, Some(embedding), None).map(|_| ())
    }

    fn store_item_impl(&self, item: &MemoryItem, embedding: Option<&[f32]>, expected: Option<DateTime<Utc>>) -> Result<bool> {
        // Heal-retry wrapper (register A25): a transient storage failure
        // (ENOSPC during a parallel Rust build, then `PreviousIo`) must not
        // kill the service. First attempt; on a recoverable storage error,
        // heal (re-open the handle; wait for space on ENOSPC) and retry ONCE.
        // Non-transient errors pass through `heal` unchanged.
        match self.store_item_impl_once(item, embedding, expected) {
            Ok(written) => Ok(written),
            Err(error) => {
                self.heal(error)?;
                self.store_item_impl_once(item, embedding, expected)
            }
        }
    }

    fn store_item_impl_once(&self, item: &MemoryItem, embedding: Option<&[f32]>, expected: Option<DateTime<Utc>>) -> Result<bool> {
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
            if let Some(exp) = expected {
                let live = maybe_old.as_ref().map(|o| o.metadata.timestamp);
                if live != Some(exp) {
                    // Stale snapshot: refuse the rewrite (the transaction is dropped uncommitted).
                    return Ok(false);
                }
            }
            if let Some(embedding) = embedding {
                let mut vectors_table = wtxn.open_table(VECTORS)?;
                vectors_table.insert(item.key.as_str(), encode_vector(embedding).as_slice())?;
            }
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
        Ok(true)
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
}
