impl RedbStore {

    /// Soft-delete: move the item from `ITEMS` (and every index table) into
    /// `ARCHIVE`, tagged with the current UTC timestamp. One atomic
    /// `WriteTransaction`.
    ///
    /// Also removes the item's `VECTORS` (and `PENDING_VECTORS`) row in the
    /// same transaction, so the startup HNSW rebuild
    /// (`AgentMemory::new` reading [`all_vectors`][Self::all_vectors])
    /// reflects deletions across restarts.
    pub fn archive_item(&self, key: &str) -> Result<()> {
        self.archive_item_impl(key, None).map(|_| ())
    }

    /// Compare-and-swap archive (DEF-032e): archive `key` only when the live record's
    /// `metadata.timestamp` still equals `expected`; returns `Ok(false)` (nothing archived)
    /// when the live item is absent or changed since the snapshot.
    pub fn archive_item_if_timestamp(
        &self,
        key: &str,
        expected: DateTime<Utc>,
    ) -> Result<bool> {
        self.archive_item_impl(key, Some(expected))
    }

    fn archive_item_impl(&self, key: &str, expected: Option<DateTime<Utc>>) -> Result<bool> {
        match self.archive_item_once(key, expected) {
            Ok(ok) => Ok(ok),
            Err(error) => {
                self.heal(error)?;
                self.archive_item_once(key, expected)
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

    fn archive_item_once(&self, key: &str, expected: Option<DateTime<Utc>>) -> Result<bool> {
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
                // Already absent, nothing to archive.
                None => return Ok(expected.is_none()),
            };
            if let Some(exp) = expected
                && item.metadata.timestamp != exp
            {
                // Stale snapshot: leave the fresh item live (transaction dropped uncommitted).
                return Ok(false);
            }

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
        Ok(true)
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
}
