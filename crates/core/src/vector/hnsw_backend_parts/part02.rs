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
