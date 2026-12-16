impl VectorBackend for HnswBackend {
    fn insert(&self, key: &str, embedding: &[f32]) -> Result<()> {
        // Record BEFORE touching the index: a write that arrives while `rebuild` is building must survive the swap.
        {
            let mut j = self.journal.lock().unwrap();
            if let Some(entries) = j.as_mut() {
                entries.push((key.to_string(), Some(embedding.to_vec())));
            }
        }
        let mut guard = self.inner.write().unwrap();
        let inner = guard.get_or_insert_with(Inner::new);

        // Soft-delete any prior entry for this key (including in the pending buffer).
        if let Some(&old_id) = inner.key_to_id.get(key) {
            inner.deleted.insert(old_id);
            inner.id_to_key.remove(&old_id);
            inner.key_to_id.remove(key);
        }
        // Also remove from pending if still there (key not yet flushed to graph).
        inner.pending.retain(|(k, _)| k != key);

        // Check if the codebook is already fitted (read lock, no deadlock
        // because we never hold the inner write-lock when acquiring codebook).
        let has_codebook = {
            drop(guard); // release inner write-lock before acquiring codebook read-lock
            let cb_has = self.codebook.read().unwrap().is_some();
            guard = self.inner.write().unwrap();
            // inner ref is now invalid; re-borrow
            cb_has
        };

        let inner = guard.get_or_insert_with(Inner::new);

        if !has_codebook {
            // Pre-calibration phase: buffer the embedding.
            inner.pending.push((key.to_string(), embedding.to_vec()));

            if inner.pending.len() >= self.calibration_sample_size {
                // Fit the codebook from the buffered embeddings.
                let pending_embeddings: Vec<Vec<f32>> =
                    inner.pending.iter().map(|(_, e)| e.clone()).collect();
                let new_codebook = QuantizationCodebook::fit(&pending_embeddings);

                // Store the codebook (release inner lock first to avoid re-entrant
                // deadlock scenario — codebook write-lock acquired while inner
                // write-lock is held; this ordering must be consistent everywhere).
                drop(guard);
                *self.codebook.write().unwrap() = Some(new_codebook.clone());
                guard = self.inner.write().unwrap();
                let inner = guard.get_or_insert_with(Inner::new);

                Self::flush_pending(inner, &new_codebook);
            }
        } else {
            // Post-calibration phase: insert directly into the HNSW graph.
            let id = inner.next_id;
            inner.next_id += 1;
            inner.key_to_id.insert(key.to_string(), id);
            inner.id_to_key.insert(id, key.to_string());

            // Quantize and store in the side map for get_embedding() retrieval.
            let codebook = self.codebook.read().unwrap();
            if let Some(cb) = codebook.as_ref() {
                let quantized = cb.quantize(embedding);
                inner
                    .quantized_embeddings
                    .insert(key.to_string(), quantized);
            }

            if inner.hnsw.is_none() {
                // Defensive: codebook fitted but graph not yet created
                // (can happen if flush_pending was called with an empty pending list).
                inner.hnsw = Some(Hnsw::new(
                    MAX_NB_CONNECTION,
                    1024,
                    MAX_LAYER,
                    EF_CONSTRUCTION,
                    DistCosine {},
                ));
            }

            if let Some(hnsw) = &inner.hnsw {
                hnsw.insert((embedding, id));
            }
        }

        Ok(())
    }

    fn remove(&self, key: &str) -> Result<()> {
        // A deletion that lands during a rebuild must survive the swap as well.
        {
            let mut j = self.journal.lock().unwrap();
            if let Some(entries) = j.as_mut() {
                entries.push((key.to_string(), None));
            }
        }
        let mut guard = self.inner.write().unwrap();
        if let Some(inner) = guard.as_mut() {
            if let Some(&id) = inner.key_to_id.get(key) {
                inner.deleted.insert(id);
                inner.id_to_key.remove(&id);
                inner.key_to_id.remove(key);
            }
            // Also prune from the pending pre-calibration buffer.
            inner.pending.retain(|(k, _)| k != key);
            // Remove from quantized embedding store.
            inner.quantized_embeddings.remove(key);
        }
        Ok(())
    }

    fn search(&self, query: &[f32], k: usize) -> Result<Vec<(String, f32)>> {
        let guard = self.inner.read().unwrap();
        let inner = match guard.as_ref() {
            None => return Ok(vec![]),
            Some(inner) => inner,
        };

        let hnsw = match &inner.hnsw {
            // Still in the pre-calibration phase — no graph yet.
            None => return Ok(vec![]),
            Some(h) => h,
        };

        if k == 0 {
            return Ok(vec![]);
        }

        // Over-fetch to account for soft-deleted items in the result set.
        let over_fetch = (k + inner.deleted.len() + 1).max(k * 2);
        // Compute ef to guarantee we retrieve at least over_fetch neighbors from HNSW,
        // ensuring soft-deleted items don't cause under-delivery. Use the minimal policy:
        // ef >= over_fetch, with a floor at EF_SEARCH (64) for normal cases.
        let ef = over_fetch.max(EF_SEARCH);
        let neighbours = hnsw.search(query, over_fetch, ef);

        let mut results: Vec<(String, f32)> = neighbours
            .into_iter()
            .filter(|n| !inner.deleted.contains(&n.d_id))
            .filter_map(|n| {
                inner
                    .id_to_key
                    .get(&n.d_id)
                    .map(|key| (key.clone(), 1.0 - n.distance))
            })
            .collect();

        // Sort descending by similarity score and cap at k.
        results.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        results.truncate(k);
        Ok(results)
    }

    fn rebuild(&self, items: &[(String, Vec<f32>)]) -> Result<()> {
        rebuild_index(self, items)
    }

    fn get_embedding(&self, key: &str) -> crate::error::Result<Option<Vec<f32>>> {
        let guard = self.inner.read().unwrap();
        match guard.as_ref() {
            None => Ok(None),
            Some(inner) => {
                // Retrieve quantized i8 and dequantize via codebook.
                match inner.quantized_embeddings.get(key) {
                    None => Ok(None),
                    Some(quantized) => {
                        // Prefer the codebook stored WITH these entries; fall back to the backend's current one only
                        // for entries whose inner predates the co-location (a pre-calibration buffer is raw, so this
                        // fallback should never be reached with quantised data).
                        let owned;
                        let codebook = match inner.quantization.as_ref() {
                            Some(cb) => cb,
                            None => {
                                owned = self.codebook.read().unwrap();
                                match owned.as_ref() {
                                    Some(cb) => cb,
                                    None => return Ok(None),
                                }
                            }
                        };
                        match Some(codebook) {
                            None => {
                                // Codebook not yet fitted — should not happen for post-calibration items.
                                // Return None as a safe fallback.
                                Ok(None)
                            }
                            Some(cb) => Ok(Some(cb.dequantize(quantized))),
                        }
                    }
                }
            }
        }
    }

    fn len(&self) -> usize {
        let guard = self.inner.read().unwrap();
        match guard.as_ref() {
            None => 0,
            Some(inner) => {
                // Live entries in the HNSW graph.
                let hnsw_live = inner
                    .key_to_id
                    .values()
                    .filter(|id| !inner.deleted.contains(id))
                    .count();
                // Plus entries still in the pending buffer (not yet in the graph).
                hnsw_live + inner.pending.len()
            }
        }
    }

    fn maybe_rebuild(&self) -> Result<bool> {
        let guard = self.inner.read().unwrap();
        let inner = match guard.as_ref() {
            None => return Ok(false),
            Some(i) => i,
        };

        // Check if tombstone count exceeds 20% threshold.
        let live_count = inner
            .key_to_id
            .values()
            .filter(|id| !inner.deleted.contains(id))
            .count();

        if live_count == 0 {
            drop(guard);
            *self.inner.write().unwrap() = None;
            *self.codebook.write().unwrap() = None;
            return Ok(true);
        }

        let tombstone_count = inner.deleted.len();
        let should_rebuild = tombstone_count > live_count / 5; // 20% threshold

        if !should_rebuild {
            return Ok(false);
        }

        // Release the read lock before acquiring write lock.
        drop(guard);

        // Collect live (key, embedding) pairs for rebuild.
        let guard = self.inner.read().unwrap();
        let inner = match guard.as_ref() {
            None => return Ok(false),
            Some(i) => i,
        };

        let codebook = self.codebook.read().unwrap();
        let cb = match codebook.as_ref() {
            Some(c) => c,
            None => return Ok(false), // Codebook not fitted; cannot rebuild.
        };

        let items: Vec<(String, Vec<f32>)> = inner
            .key_to_id
            .iter()
            .filter_map(|(key, id)| {
                if !inner.deleted.contains(id) {
                    inner
                        .quantized_embeddings
                        .get(key)
                        .map(|quantized| (key.clone(), cb.dequantize(quantized)))
                } else {
                    None
                }
            })
            .collect();

        drop(guard);
        // Drop the codebook read guard too: `rebuild` takes
        // `self.codebook.write()`, and std's RwLock is not reentrant —
        // holding the read guard here self-deadlocks the calling thread.
        drop(codebook);

        // Rebuild with live items only (clears tombstones).
        self.rebuild(&items)?;
        Ok(true)
    }

    /// F05b (Opus full-codebase review 2026-12-16): tombstone rebuild from the RAW vectors the
    /// caller read from the store — not from the quantized side map (dequantizing lowered recall
    /// and made the saved cache's hashes disagree with the stored vectors, so the next boot threw
    /// the dump away). `begin_rebuild` is opened BEFORE the raw snapshot is taken.
    fn maybe_rebuild_from(&self, raw: &[(String, Vec<f32>)]) -> Result<bool> {
        let guard = self.inner.read().unwrap();
        let inner = match guard.as_ref() {
            None => return Ok(false),
            Some(i) => i,
        };
        let live_count = inner
            .key_to_id
            .values()
            .filter(|id| !inner.deleted.contains(id))
            .count();
        if live_count == 0 {
            drop(guard);
            *self.inner.write().unwrap() = None;
            *self.codebook.write().unwrap() = None;
            return Ok(true);
        }
        let tombstone_count = inner.deleted.len();
        if tombstone_count <= live_count / 5 {
            return Ok(false);
        }
        let live_keys: Vec<String> = inner
            .key_to_id
            .iter()
            .filter(|(_, id)| !inner.deleted.contains(*id))
            .map(|(key, _)| key.clone())
            .collect();
        drop(guard);
        // Journal already opened by the caller (before it read `raw`); idempotent here.
        self.begin_rebuild();
        let raw_by_key: HashMap<&str, &Vec<f32>> =
            raw.iter().map(|(k, v)| (k.as_str(), v)).collect();
        let items: Vec<(String, Vec<f32>)> = live_keys
            .into_iter()
            .filter_map(|k| raw_by_key.get(k.as_str()).map(|v| (k, (*v).clone())))
            .collect();
        if items.is_empty() {
            // No raw vector found for any live key: rebuild from the side map rather than empty
            // the index with items still live.
            return self.maybe_rebuild();
        }
        self.rebuild(&items)?;
        Ok(true)
    }
}

impl HnswBackend {
    /// Estimate the memory usage of the quantized embeddings side map in bytes.
    /// Returns the sum of all Vec<i8> lengths stored in quantized_embeddings.
    pub fn side_map_bytes(&self) -> usize {
        let guard = self.inner.read().unwrap();
        match guard.as_ref() {
            None => 0,
            Some(inner) => inner.quantized_embeddings.values().map(|v| v.len()).sum(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_side_map_bytes_accumulates_correctly() {
        // Verify that side_map_bytes() accumulates quantized vector sizes.
        // With 384-dim vectors (1 byte per i8 element), inserting 10 vectors
        // should result in ~3840 bytes.
        let backend = HnswBackend::with_calibration(1000, 4);

        // Create a simple codebook for 384-dim vectors.
        let samples: Vec<Vec<f32>> = (0..4)
            .map(|i| (0..384).map(|j| (i * 384 + j) as f32 / 1536.0).collect())
            .collect();
        let codebook = QuantizationCodebook::fit(&samples);

        // Manually insert quantized vectors (simulating post-calibration path).
        {
            let mut guard = backend.inner.write().unwrap();
            let inner = guard.get_or_insert_with(Inner::new);
            *backend.codebook.write().unwrap() = Some(codebook.clone());

            // Create a fake HNSW to avoid panics on insert.
            inner.hnsw = Some(Hnsw::new(
                MAX_NB_CONNECTION,
                100,
                MAX_LAYER,
                EF_CONSTRUCTION,
                DistCosine {},
            ));

            // Manually populate quantized_embeddings (bypassing insert's locking).
            for i in 0..10 {
                let embedding: Vec<f32> = (0..384).map(|j| (i * 384 + j) as f32 / 3840.0).collect();
                let quantized = codebook.quantize(&embedding);
                inner
                    .quantized_embeddings
                    .insert(format!("key-{}", i), quantized);
            }
        }

        // Verify side_map_bytes accumulates correctly.
        let bytes = backend.side_map_bytes();
        // 10 items * 384 bytes/item = 3840 bytes
        assert_eq!(
            bytes, 3840,
            "side_map_bytes should be 10 * 384 = 3840; got {}",
            bytes
        );

        // Verify that removing an item decreases side_map_bytes.
        backend.remove("key-0").ok();
        let bytes_after = backend.side_map_bytes();
        assert_eq!(
            bytes_after, 3456,
            "after removing 1 item, should be 9 * 384 = 3456; got {}",
            bytes_after
        );
    }
}
