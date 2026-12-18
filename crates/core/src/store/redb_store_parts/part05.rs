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

impl RedbStore {
    /// DEF-054: size in bytes of the live database file (0 when the file is missing).
    pub fn file_len(&self) -> u64 {
        std::fs::metadata(&self.db_path).map(|m| m.len()).unwrap_or(0)
    }

    /// DEF-054: redb in-place compaction (`redb::Database::compact`). Measured 2026-12-18 with
    /// redb 2.6.3: it returns `Ok(true)` but does NOT shrink the file on a workload with 300 of
    /// 400 keys hard-deleted (4.7 MB -> 6.4 MB) — this returns the measured sizes, never a
    /// claim of reduction; reclaiming space needs the rebuild path of DEF-054b.
    /// Needs to own the only handle to the database: the
    /// handle slot is emptied under the write lock (no new operation can start) and
    /// `Arc::try_unwrap` succeeds only when no in-flight operation still holds a clone. On
    /// busy it puts the handle back untouched and returns `Err` with a reason.
    pub fn compact_file(&self) -> std::result::Result<crate::memory::CompactOutcome, String> {
        let before_bytes = self.file_len();
        let mut slot = self.db.write().expect("redb handle lock poisoned");
        let Some(arc) = slot.take() else {
            return Err("database handle unavailable (heal in progress); retry".to_string());
        };
        let mut db = match std::sync::Arc::try_unwrap(arc) {
            Ok(db) => db,
            Err(arc) => {
                *slot = Some(arc);
                return Err("database is busy (an operation or read transaction is open); retry when idle".to_string());
            }
        };
        let res = db.compact();
        if let Err(e) = res {
            *slot = Some(std::sync::Arc::new(db));
            return Err(format!("redb compaction failed: {e}"));
        }
        let compacted = res.unwrap_or(false);
        // redb applies the file truncation when the handle is closed (its own integration test
        // measures the size after drop), so close, measure, then reopen and publish the handle.
        drop(db);
        let after_bytes = self.file_len();
        match redb::Database::open(&self.db_path) {
            Ok(fresh) => {
                *slot = Some(std::sync::Arc::new(fresh));
                Ok(crate::memory::CompactOutcome {
                    before_bytes,
                    after_bytes,
                    compacted,
                })
            }
            Err(e) => {
                // Slot stays empty: db_handle() short-waits and the heal path reopens; report
                // the failure so the operator knows the store is momentarily unavailable.
                Err(format!("reopen after compaction failed: {e}"))
            }
        }
    }
}

impl RedbStore {
    /// spec-47 (DEF-058): copy the live store into a fresh file under ONE read transaction —
    /// point-in-time consistent across every table while the service keeps writing.
    pub fn export_snapshot(
        &self,
        dst: &std::path::Path,
        batch_rows: usize,
    ) -> std::result::Result<crate::store::rebuild::ExportSummary, String> {
        let db = self.db_handle();
        crate::store::rebuild_export::export_snapshot(&db, dst, batch_rows)
    }
}
