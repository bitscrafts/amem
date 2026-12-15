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
//! (relative to this crate's root, `crates/core/`). Per this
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
/// A write recorded while a rebuild is in flight: the key, and the embedding it carried (`None` for a removal).
///
/// Named rather than inlined because the type is the documentation here: `Option<Vec<f32>>` inside a `Vec` inside an
/// `Option` inside a `Mutex` is a sentence clippy is right to refuse, and the reader needs the sentence.
type JournalEntry = (String, Option<Vec<f32>>);

/// The write journal: `None` when no rebuild is in flight, `Some(entries)` while one is.
type WriteJournal = std::sync::Mutex<Option<Vec<JournalEntry>>>;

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
    /// THE CODEBOOK THAT ENCODED `quantized_embeddings`, kept here so the two swap together (2026-12-13).
    ///
    /// They used to live in separate locks, and `rebuild` published the new codebook at the start while the old
    /// `quantized_embeddings` stayed live until the swap at the end: for the whole duration of a build,
    /// `get_embedding` dequantised vectors with a codebook that had never seen them, returning plausible-looking
    /// garbage. A reader of `inner` now always gets the codebook its data was encoded with — the invariant is
    /// structural, not a matter of publishing order.
    quantization: Option<QuantizationCodebook>,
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
            quantization: None,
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
    /// WRITE JOURNAL, open only while a `rebuild` is in flight (2026-12-13).
    ///
    /// `rebuild` is handed a SNAPSHOT of the persisted vectors and swaps in a brand-new index at the end. Any write
    /// that lands between the snapshot and the swap used to be applied to the OLD index and then thrown away with
    /// it — silently, which is the worst kind of loss. While the journal is `Some`, every insert/remove is recorded
    /// here and replayed against the new index immediately after the swap. `Some(vec![])` = a rebuild is running;
    /// `None` = no rebuild, journal nothing.
    journal: WriteJournal,
    /// Base directory for any on-disk persistence this backend needs.
    _data_dir: PathBuf,
    /// Number of raw embeddings to buffer before fitting the initial codebook.
    calibration_sample_size: usize,
}

impl HnswBackend {
    /// Opens the write journal. **Call this BEFORE taking the snapshot you are about to pass to [`Self::rebuild`].**
    ///
    /// The window that matters is not "while rebuild runs" — it is "from the moment the snapshot is read until the new
    /// index is installed". A write landing between the two used to be applied to the index that was about to be
    /// thrown away, and there is no way for `rebuild` to see it: by then the snapshot no longer contains it. Opening
    /// the journal first closes that gap, and it is idempotent so `rebuild` may open it again safely.
    pub fn begin_rebuild(&self) {
        let mut j = self.journal.lock().unwrap();
        if j.is_none() {
            *j = Some(Vec::new());
        }
    }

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
            journal: std::sync::Mutex::new(None),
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
            journal: std::sync::Mutex::new(None),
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
        // The codebook travels with the entries it encoded.
        inner.quantization = Some(codebook.clone());
    }
}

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
        // Idempotent: a caller that honoured the contract already called `begin_rebuild()` before snapshotting, which
        // is the only way a write landing between the snapshot and this line can be caught.
        self.begin_rebuild();
        if items.is_empty() {
            // Reset to fully empty state.
            *self.inner.write().unwrap() = None;
            *self.codebook.write().unwrap() = None;
            // A rebuild that ends here must not leave the journal open, or every later write would accumulate in it
            // forever.
            *self.journal.lock().unwrap() = None;
            return Ok(());
        }

        // A rebuild of a large store is minutes of single-threaded work (2026-12-13: a 1.6 GB store kept the
        // process at one core for more than ten minutes with NOT ONE line in the journal, which is
        // indistinguishable from a hang). These lines make the work visible while it happens: the cost is
        // legitimate, the silence was not.
        let started = std::time::Instant::now();
        tracing::info!(
            vectors = items.len(),
            "index rebuild: start — fitting the codebook, then inserting every vector"
        );

        // Fit a new codebook from all provided embeddings.
        let embeddings: Vec<Vec<f32>> = items.iter().map(|(_, e)| e.clone()).collect();
        let new_codebook = QuantizationCodebook::fit(&embeddings);
        *self.codebook.write().unwrap() = Some(new_codebook.clone());
        tracing::info!(
            vectors = items.len(),
            elapsed_ms = started.elapsed().as_millis() as u64,
            "index rebuild: codebook fitted"
        );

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
        new_inner.quantization = Some(new_codebook.clone());
        // The side maps and the codebook quantisation are cheap and sequential; the graph work is not. Build the
        // pairs first so the expensive part can be handed to the crate's parallel insert in one call per batch.
        let mut pairs: Vec<(&Vec<f32>, usize)> = Vec::with_capacity(items.len());
        for (key, emb) in items.iter() {
            let id = new_inner.next_id;
            new_inner.next_id += 1;
            new_inner.key_to_id.insert(key.clone(), id);
            new_inner.id_to_key.insert(id, key.clone());
            // Quantize and preserve for get_embedding() retrieval.
            new_inner
                .quantized_embeddings
                .insert(key.clone(), new_codebook.quantize(emb));
            pairs.push((emb, id));
        }
        tracing::info!(
            vectors = pairs.len(),
            elapsed_ms = started.elapsed().as_millis() as u64,
            "index rebuild: side maps built — starting the graph insert"
        );

        // PARALLEL INSERT (2026-12-13). The sequential loop inserted one vector at a time and was measured at
        // 90 -> 9.7 vectors/s as the graph grew: ~62 minutes for 39 645 vectors, every boot. `hnsw_rs` 0.3.4 ships
        // `parallel_insert` (Rayon over the same `insert`, which takes `&self`), and its own doc says the number of
        // insertions asked for should be "typically 1000 * the number of threads". The batch is therefore sized from
        // the machine, and overridable for the measurement that decides whether it stays.
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let batch_size = std::env::var("AMEM_INDEX_BATCH")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|n| *n > 0)
            .unwrap_or(threads * 1000);

        tracing::info!(
            vectors = pairs.len(),
            threads,
            batch_size,
            "index rebuild: parallel insert — batches of {batch_size} over {threads} threads"
        );

        let mut done = 0usize;
        for chunk in pairs.chunks(batch_size) {
            hnsw.parallel_insert(chunk);
            done += chunk.len();
            tracing::info!(
                done,
                total = pairs.len(),
                pct = (done * 100) / pairs.len(),
                elapsed_s = started.elapsed().as_secs(),
                "index rebuild: progress"
            );
        }
        new_inner.hnsw = Some(hnsw);

        *self.inner.write().unwrap() = Some(new_inner);

        // Close the journal and replay it against the index just installed. Taken AFTER the swap, so a write arriving
        // during the replay lands in the new index directly (the journal is `None` again) and cannot be lost either.
        let replay = self.journal.lock().unwrap().take().unwrap_or_default();
        if !replay.is_empty() {
            tracing::info!(
                writes = replay.len(),
                "index rebuild: replaying writes that arrived during the build"
            );
            for (key, value) in replay {
                match value {
                    Some(embedding) => self.insert(&key, &embedding)?,
                    None => self.remove(&key)?,
                }
            }
        }
        tracing::info!(
            vectors = items.len(),
            elapsed_s = started.elapsed().as_secs(),
            "index rebuild: done — semantic search is available"
        );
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
