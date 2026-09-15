//! [`HnswBackend`]: the always-compiled, embedded default
//! [`crate::vector::VectorBackend`] implementation.
//!
//! Uses [`hnsw_rs`](https://docs.rs/hnsw_rs) directly for the approximate
//! nearest-neighbour graph, and [`crate::quantize::QuantizationCodebook`]
//! for int8 scalar quantization of stored vectors (see `quantize.rs`'s
//! module doc comment for the algorithm).
//!
//! ## Prior art
//!
//! The incremental-insert-with-soft-delete design (avoiding a full
//! `O(n log n × d)` rebuild on every insert) is inspired by a read-only
//! reference copy of a prior `hnsw_rs`-based vector index implementation,
//! kept at
//! `../../docs/agent-memory/prior-art/orki-vector_index.rs.reference`
//! (relative to this crate's root, `agent-memory-core/`). Per this
//! workspace's hard constraint (see `CLAUDE.md`), that reference copy is
//! never compiled or imported — `HnswBackend` below is an **independent
//! reimplementation** that additionally integrates
//! `crate::quantize::QuantizationCodebook`, which the reference design does
//! not have (it stores raw `f32` vectors; this backend stores quantized
//! `i8` vectors dequantized on read/insert).
//!
//! ## Lifetime note
//!
//! `hnsw_rs::Hnsw<'b, T, D>` is generic over a lifetime for borrowed-slice
//! data. When inserting via `insert((&[T], usize))`, `hnsw_rs` copies the
//! slice internally into a `Vec<T>` (the `PointData::V` variant), so the
//! graph can be typed as `Hnsw<'static, f32, DistCosine>` without requiring
//! any data to outlive the graph itself. This avoids `Box::leak` usage —
//! the `'static` bound is satisfied by always inserting owned-copy data.
//!
//! ## Calibration dance
//!
//! The first `calibration_sample_size` embeddings are buffered in a
//! `pending` Vec (raw `f32`). Once the buffer fills, [`QuantizationCodebook::fit`]
//! is called, the pending embeddings are flushed into the HNSW graph, and
//! all subsequent inserts go directly into the graph. This ensures the
//! codebook is fit from a representative initial distribution before the
//! HNSW graph is populated.

// `result_large_err` is a crate-wide design concern deferred to a later stage.
#![allow(clippy::result_large_err)]

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::RwLock;

use hnsw_rs::hnsw::Hnsw;
use hnsw_rs::prelude::DistCosine;

use crate::error::Result;
use crate::quantize::QuantizationCodebook;
use crate::vector::backend::VectorBackend;

// HNSW construction parameters — tuned for research-scale corpora:
// - max_nb_connection = 16: moderate graph connectivity (standard value)
// - max_layer = 16: sufficient for up to ~1M items
// - ef_construction = 200: high recall at insert time
// These match the reference design's parameters.
const MAX_NB_CONNECTION: usize = 16;
const MAX_LAYER: usize = 16;
const EF_CONSTRUCTION: usize = 200;
const EF_SEARCH: usize = 64;

/// Mutable inner state, held behind a single [`RwLock`] for thread safety.
struct Inner {
    /// The live HNSW graph (`None` until the first post-calibration flush).
    hnsw: Option<Hnsw<'static, f32, DistCosine>>,
    /// key -> internal HNSW numeric id.
    key_to_id: HashMap<String, usize>,
    /// internal HNSW numeric id -> key.
    id_to_key: HashMap<usize, String>,
    /// Soft-deleted internal ids, filtered out at search time.
    deleted: HashSet<usize>,
    /// Next internal id to assign on insert.
    next_id: usize,
    /// Pre-calibration buffer: raw embeddings waiting for codebook fit.
    /// Each entry is `(key, embedding)`.
    pending: Vec<(String, Vec<f32>)>,
    /// key -> quantized i8 embedding, populated on every insert (both pending and
    /// post-calibration).  Enables `get_embedding()` without re-embedding by
    /// dequantizing via the codebook. Entries are removed on `remove()` and
    /// `rebuild()`. Memory cost is O(n × dim / 4) vs. raw f32
    /// (i8 = 1 byte per element, f32 = 4 bytes per element).
    quantized_embeddings: HashMap<String, Vec<i8>>,
}

impl Inner {
    fn new() -> Self {
        Self {
            hnsw: None,
            key_to_id: HashMap::new(),
            id_to_key: HashMap::new(),
            deleted: HashSet::new(),
            next_id: 0,
            pending: Vec::new(),
            quantized_embeddings: HashMap::new(),
        }
    }
}

/// Embedded HNSW vector backend with int8 quantized storage.
///
/// Constructed once by [`crate::memory::AgentMemory::new`] when
/// `MemoryConfig::vector_backend` is `VectorBackendKind::Hnsw`, then
/// referenced everywhere else in the crate only via the
/// [`VectorBackend`] trait object.
pub struct HnswBackend {
    /// Inner mutable state — lazily initialized on first insert.
    inner: RwLock<Option<Inner>>,
    /// Quantization codebook. `None` until `calibration_sample_size` raw
    /// embeddings have been buffered and [`QuantizationCodebook::fit`] has
    /// run; `Some` afterward.
    codebook: RwLock<Option<QuantizationCodebook>>,
    /// Base directory for any on-disk persistence this backend needs.
    _data_dir: PathBuf,
    /// Number of raw embeddings to buffer before fitting the initial codebook.
    calibration_sample_size: usize,
}

impl HnswBackend {
    /// Construct an empty backend, hinting at `expected_capacity` initial
    /// elements for HNSW graph sizing (a hint only — `hnsw_rs` grows
    /// dynamically beyond it).
    ///
    /// Uses 256 as the default `calibration_sample_size`, matching
    /// `MemoryConfig::default()`.
    pub fn new(expected_capacity: usize) -> Self {
        let _ = expected_capacity;
        Self {
            inner: RwLock::new(None),
            codebook: RwLock::new(None),
            _data_dir: PathBuf::new(),
            calibration_sample_size: 256,
        }
    }

    /// Construct with an explicit calibration sample size (used by tests
    /// that set a small `MemoryConfig::calibration_sample_size`).
    pub fn with_calibration(expected_capacity: usize, calibration_sample_size: usize) -> Self {
        let _ = expected_capacity;
        Self {
            inner: RwLock::new(None),
            codebook: RwLock::new(None),
            _data_dir: PathBuf::new(),
            calibration_sample_size,
        }
    }

    /// Flush the pending pre-calibration buffer into the HNSW graph.
    ///
    /// Fits the codebook from the buffered embeddings, creates a new HNSW
    /// graph, inserts all pending items. Resets `key_to_id`, `id_to_key`,
    /// `next_id`, and `deleted` before populating from pending, so the
    /// mapping is always consistent with the graph.
    ///
    /// `inner.pending` must be non-empty when this is called.
    fn flush_pending(inner: &mut Inner, codebook: &QuantizationCodebook) {
        // Capacity: all pending items plus head-room for future inserts.
        let capacity = inner.pending.len() + 1024;
        let hnsw = Hnsw::new(
            MAX_NB_CONNECTION,
            capacity,
            MAX_LAYER,
            EF_CONSTRUCTION,
            DistCosine {},
        );

        // Reset index state — flush_pending owns the canonical mapping.
        inner.key_to_id.clear();
        inner.id_to_key.clear();
        inner.deleted.clear();
        inner.next_id = 0;

        // Drain the pending buffer and insert into the graph.
        let pending = std::mem::take(&mut inner.pending);
        for (key, emb) in pending {
            let id = inner.next_id;
            inner.next_id += 1;
            inner.key_to_id.insert(key.clone(), id);
            inner.id_to_key.insert(id, key.clone());
            // Quantize the embedding and store the i8 version in the side map.
            let quantized = codebook.quantize(&emb);
            inner.quantized_embeddings.insert(key, quantized);
            // Store raw f32 in the HNSW graph for accurate ANN search.
            hnsw.insert((emb.as_slice(), id));
        }

        inner.hnsw = Some(hnsw);
    }
}

impl VectorBackend for HnswBackend {
    fn insert(&self, key: &str, embedding: &[f32]) -> Result<()> {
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
                inner.quantized_embeddings.insert(key.to_string(), quantized);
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
        if items.is_empty() {
            // Reset to fully empty state.
            *self.inner.write().unwrap() = None;
            *self.codebook.write().unwrap() = None;
            return Ok(());
        }

        // Fit a new codebook from all provided embeddings.
        let embeddings: Vec<Vec<f32>> = items.iter().map(|(_, e)| e.clone()).collect();
        let new_codebook = QuantizationCodebook::fit(&embeddings);
        *self.codebook.write().unwrap() = Some(new_codebook.clone());

        // Build a fresh HNSW graph.
        let capacity = items.len() + 1024;
        let hnsw = Hnsw::new(
            MAX_NB_CONNECTION,
            capacity,
            MAX_LAYER,
            EF_CONSTRUCTION,
            DistCosine {},
        );

        let mut new_inner = Inner::new();
        for (key, emb) in items {
            let id = new_inner.next_id;
            new_inner.next_id += 1;
            new_inner.key_to_id.insert(key.clone(), id);
            new_inner.id_to_key.insert(id, key.clone());
            // Quantize and preserve for get_embedding() retrieval.
            let quantized = new_codebook.quantize(emb);
            new_inner.quantized_embeddings.insert(key.clone(), quantized);
            hnsw.insert((emb.as_slice(), id));
        }
        new_inner.hnsw = Some(hnsw);

        *self.inner.write().unwrap() = Some(new_inner);
        Ok(())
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
                        let codebook = self.codebook.read().unwrap();
                        match codebook.as_ref() {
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
}

impl HnswBackend {
    /// Estimate the memory usage of the quantized embeddings side map in bytes.
    /// Returns the sum of all Vec<i8> lengths stored in quantized_embeddings.
    pub fn side_map_bytes(&self) -> usize {
        let guard = self.inner.read().unwrap();
        match guard.as_ref() {
            None => 0,
            Some(inner) => inner
                .quantized_embeddings
                .values()
                .map(|v| v.len())
                .sum(),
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
            .map(|i| (0..384).map(|j| ((i * 384 + j) as f32 / 1536.0)).collect())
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
                let embedding: Vec<f32> =
                    (0..384).map(|j| ((i * 384 + j) as f32 / 3840.0)).collect();
                let quantized = codebook.quantize(&embedding);
                inner.quantized_embeddings.insert(format!("key-{}", i), quantized);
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
