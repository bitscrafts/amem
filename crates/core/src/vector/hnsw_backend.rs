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
use hnsw_rs::prelude::{AnnT, DistCosine, HnswIo};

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

/// 64-bit FNV-1a over a vector's f32 bits: the per-key fingerprint stored beside the id in the cache, so a
/// CHANGED vector under the same key is re-inserted instead of answering with the dumped one (N4-2).
fn vector_hash(v: &[f32]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for x in v {
        for b in x.to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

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
    /// Base directory of the store; `data_dir/hnsw-cache/` holds the dumped graph (NEED-004).
    /// Empty when the backend was built without one (tests) — then the cache is simply never used.
    data_dir: PathBuf,
    /// Number of raw embeddings to buffer before fitting the initial codebook.
    calibration_sample_size: usize,
    /// Whether the next `rebuild` may restore the on-disk dump (NEED-004). TRUE only for the BOOT rebuild:
    /// a runtime rebuild (consolidation, recalibration) must really rebuild from the vectors it is handed —
    /// restoring there would keep the dumped vectors and stop tombstone compaction from compacting (N4-1).
    restore_once: std::sync::atomic::AtomicBool,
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
            data_dir: PathBuf::new(),
            calibration_sample_size: 256,
            restore_once: std::sync::atomic::AtomicBool::new(true),
        }
    }

    /// Construct with a calibration sample size AND the store's base directory: with a directory the backend
    /// dumps its HNSW graph to `<data_dir>/hnsw-cache/` after every rebuild and loads it back on the next boot
    /// (NEED-004), reconciling the items written since the dump instead of re-inserting the whole corpus.
    pub fn with_calibration_dir(
        expected_capacity: usize,
        calibration_sample_size: usize,
        data_dir: PathBuf,
    ) -> Self {
        let _ = expected_capacity;
        Self {
            inner: RwLock::new(None),
            codebook: RwLock::new(None),
            journal: std::sync::Mutex::new(None),
            data_dir,
            calibration_sample_size,
            restore_once: std::sync::atomic::AtomicBool::new(true),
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
            data_dir: PathBuf::new(),
            calibration_sample_size,
            restore_once: std::sync::atomic::AtomicBool::new(true),
        }
    }

    /// The cache directory, or `None` when this backend has no data dir.
    fn cache_dir(&self) -> Option<PathBuf> {
        if self.data_dir.as_os_str().is_empty() {
            None
        } else {
            Some(self.data_dir.join("hnsw-cache"))
        }
    }

    /// Try to restore the graph dumped by the previous boot (NEED-004) and reconcile it with `items`:
    /// the dumped keys that are still live keep their id, the dumped keys that are gone become tombstones,
    /// and the items written since the dump are inserted one by one. Returns `Ok(None)` when there is no
    /// usable cache — the caller then does the full rebuild.
    fn try_restore(&self, items: &[(String, Vec<f32>)]) -> Result<Option<Inner>> {
        let Some(dir) = self.cache_dir() else {
            return Ok(None);
        };
        let graph_path = dir.join("index.hnsw.graph");
        let data_path = dir.join("index.hnsw.data");
        let keys_path = dir.join("index.keys");
        if !graph_path.is_file() || !data_path.is_file() || !keys_path.is_file() {
            return Ok(None);
        }
        let sidecar = std::fs::read_to_string(&keys_path).map_err(|e| {
            crate::error::Error::Vector(format!("hnsw cache: read {keys_path:?}: {e}"))
        })?;
        let mut lines = sidecar.lines();
        // Header pins the construction parameters AND the dimension: a dump built with other parameters or
        // for vectors of another length is not reused.
        let dim = items.first().map(|(_, e)| e.len()).unwrap_or(0);
        let header = lines.next().unwrap_or("");
        let want_header = format!(
            "amem-hnsw-cache v3 dim={dim} max_nb_connection={MAX_NB_CONNECTION} max_layer={MAX_LAYER} ef_construction={EF_CONSTRUCTION}"
        );
        if header != want_header {
            return Ok(None);
        }
        // Body: `id\tkey\thash` (hash = 64-bit FNV of the key's vector). The hash is what makes a CHANGED
        // vector under the same key a re-insert instead of a stale hit (N4-2).
        let mut ids: Vec<(usize, String, u64)> = Vec::new();
        for line in lines {
            let mut it = line.splitn(3, '\t');
            let (Some(id), Some(key), Some(hash)) = (it.next(), it.next(), it.next()) else {
                continue;
            };
            let (Ok(id), Ok(hash)) = (id.parse::<usize>(), u64::from_str_radix(hash, 16)) else {
                continue;
            };
            ids.push((id, key.to_string(), hash));
        }
        let by_key: HashMap<&str, &Vec<f32>> = items.iter().map(|(k, e)| (k.as_str(), e)).collect();
        // A key is "known" only when the dump has its CURRENT vector.
        let mut known: HashSet<&str> = HashSet::new();
        for (_, key, hash) in &ids {
            if let Some(emb) = by_key.get(key.as_str())
                && vector_hash(emb) == *hash
            {
                known.insert(key.as_str());
            }
        }
        let unknown = items
            .iter()
            .filter(|(k, _)| !known.contains(k.as_str()))
            .count();
        let dumped_live = ids
            .iter()
            .filter(|(_, k, _)| known.contains(k.as_str()))
            .count();
        if unknown > 1024 || dumped_live * 2 < items.len() {
            return Ok(None);
        }
        let io: &'static mut HnswIo = Box::leak(Box::new(HnswIo::new(&dir, "index")));
        let hnsw: Hnsw<'static, f32, DistCosine> = match io.load_hnsw::<f32, DistCosine>() {
            Ok(h) => h,
            Err(e) => {
                tracing::warn!(error = %e, "index cache: dump does not load — full rebuild");
                return Ok(None);
            }
        };
        // Cheap integrity check against the "new graph, old keys" crash window (N4-4): the dump written by a
        // full rebuild has exactly one point per id in the keys file.
        if hnsw.get_nb_point() != ids.len() {
            tracing::warn!(
                points = hnsw.get_nb_point(),
                keys = ids.len(),
                "index cache: graph and keys disagree — full rebuild"
            );
            return Ok(None);
        }

        let started = std::time::Instant::now();
        let embeddings: Vec<Vec<f32>> = items.iter().map(|(_, e)| e.clone()).collect();
        let codebook = QuantizationCodebook::fit(&embeddings);

        let mut inner = Inner::new();
        inner.quantization = Some(codebook.clone());
        let mut next_id = 0usize;
        for (id, key, _) in &ids {
            if *id >= next_id {
                next_id = id + 1;
            }
            // Only a key whose vector still hashes the same keeps its id; a changed vector is a tombstone
            // plus a fresh insert below, and an absent key is a tombstone.
            if known.contains(key.as_str())
                && let Some(emb) = by_key.get(key.as_str())
            {
                inner.key_to_id.insert(key.clone(), *id);
                inner.id_to_key.insert(*id, key.clone());
                inner
                    .quantized_embeddings
                    .insert(key.clone(), codebook.quantize(emb));
            } else {
                inner.deleted.insert(*id);
            }
        }
        inner.next_id = next_id;
        let mut new_pairs: Vec<(&Vec<f32>, usize)> = Vec::new();
        for (key, emb) in items {
            if inner.key_to_id.contains_key(key) {
                continue;
            }
            let id = inner.next_id;
            inner.next_id += 1;
            inner.key_to_id.insert(key.clone(), id);
            inner.id_to_key.insert(id, key.clone());
            inner
                .quantized_embeddings
                .insert(key.clone(), codebook.quantize(emb));
            new_pairs.push((emb, id));
        }
        for (emb, id) in &new_pairs {
            hnsw.insert((emb.as_slice(), *id));
        }
        inner.hnsw = Some(hnsw);
        *self.codebook.write().unwrap() = Some(codebook);
        tracing::info!(
            vectors = items.len(),
            reused_from_dump = dumped_live,
            inserted_since_dump = new_pairs.len(),
            tombstones = inner.deleted.len(),
            elapsed_ms = started.elapsed().as_millis() as u64,
            "index cache: graph restored from the dump and reconciled (no rebuild)"
        );
        Ok(Some(inner))
    }

    /// Dump the graph and its id -> key mapping to `<data_dir>/hnsw-cache/` (NEED-004), best effort: a cache
    /// that cannot be written costs the next boot its speedup, never its correctness.
    fn save_cache(
        hnsw: &Hnsw<'static, f32, DistCosine>,
        dir: &std::path::Path,
        id_to_key: &HashMap<usize, String>,
        hashes: &HashMap<String, u64>,
        dim: usize,
    ) {
        if let Err(e) = std::fs::create_dir_all(dir) {
            tracing::warn!(error = %e, "index cache: cannot create the directory — not dumping");
            return;
        }
        // hnsw_rs 0.3.4 overwrites `index.hnsw.*` when the reload would not mmap (hnswio.rs:152-156) but
        // generates a random basename otherwise; remove our own previous dump first and check the name it
        // returns so a different name can never leave the keys file pointing at an older graph (N4-6).
        for name in ["index.hnsw.graph", "index.hnsw.data"] {
            let p = dir.join(name);
            if p.exists() {
                let _ = std::fs::remove_file(&p);
            }
        }
        let started = std::time::Instant::now();
        match hnsw.file_dump(dir, "index") {
            Ok(base) if base == "index" => {}
            Ok(base) => {
                tracing::warn!(
                    base,
                    "index cache: dump used another basename — not writing keys"
                );
                return;
            }
            Err(e) => {
                tracing::warn!(error = %e, "index cache: dump failed");
                return;
            }
        }
        let mut ids: Vec<(&usize, &String)> = id_to_key.iter().collect();
        ids.sort_by_key(|(id, _)| **id);
        let mut body = format!(
            "amem-hnsw-cache v3 dim={dim} max_nb_connection={MAX_NB_CONNECTION} max_layer={MAX_LAYER} ef_construction={EF_CONSTRUCTION}\n"
        );
        for (id, key) in ids {
            let hash = hashes.get(key).copied().unwrap_or(0);
            body.push_str(&format!("{id}\t{key}\t{hash:016x}\n"));
        }
        let tmp = dir.join("index.keys.tmp");
        let dst = dir.join("index.keys");
        if let Err(e) = std::fs::write(&tmp, body) {
            tracing::warn!(error = %e, "index cache: cannot stage the keys file");
            return;
        }
        if let Err(e) = std::fs::rename(&tmp, &dst) {
            tracing::warn!(error = %e, "index cache: cannot publish the keys file");
            return;
        }
        tracing::info!(
            elapsed_ms = started.elapsed().as_millis() as u64,
            "index cache: graph dumped"
        );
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
        // NEED-004: ONLY the boot rebuild restores the dump (`restore_once`): a runtime rebuild
        // (consolidation, recalibration) must rebuild from the vectors it is handed (N4-1).
        let allow_restore = self
            .restore_once
            .swap(false, std::sync::atomic::Ordering::SeqCst);
        let restore_attempt = if allow_restore {
            self.try_restore(items)
        } else {
            Ok(None)
        };
        match restore_attempt {
            Ok(Some(inner)) => {
                *self.inner.write().unwrap() = Some(inner);
                let replay = self.journal.lock().unwrap().take().unwrap_or_default();
                if !replay.is_empty() {
                    tracing::info!(
                        writes = replay.len(),
                        "index cache: replaying writes that arrived during the restore"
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
                    "index rebuild: done — semantic search is available (from cache)"
                );
                return Ok(());
            }
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(error = %e, "index cache: restore failed — full rebuild");
            }
        }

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
        if let Some(dir) = self.cache_dir() {
            let dim = items.first().map(|(_, e)| e.len()).unwrap_or(0);
            let hashes: HashMap<String, u64> = items
                .iter()
                .map(|(k, e)| (k.clone(), vector_hash(e)))
                .collect();
            Self::save_cache(&hnsw, &dir, &new_inner.id_to_key, &hashes, dim);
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
