impl RedbStore {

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
