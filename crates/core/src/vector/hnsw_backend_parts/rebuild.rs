// The rebuild body lives in its own file so `hnsw_backend.rs` stays under the 450-line limit.
// `include!` keeps it in this module's scope (private fields and methods stay reachable).
fn rebuild_index(backend: &HnswBackend, items: &[(String, Vec<f32>)]) -> Result<()> {
        // Idempotent: a caller that honoured the contract already called `begin_rebuild()` before snapshotting, which
        // is the only way a write landing between the snapshot and this line can be caught.
        backend.begin_rebuild();
        if items.is_empty() {
            // Reset to fully empty state.
            *backend.inner.write().unwrap() = None;
            *backend.codebook.write().unwrap() = None;
            // A rebuild that ends here must not leave the journal open, or every later write would accumulate in it
            // forever.
            *backend.journal.lock().unwrap() = None;
            return Ok(());
        }

        // A rebuild of a large store is minutes of single-threaded work (2026-12-13: a 1.6 GB store kept the
        // process at one core for more than ten minutes with NOT ONE line in the journal, which is
        // indistinguishable from a hang). These lines make the work visible while it happens: the cost is
        // legitimate, the silence was not.
        let started = std::time::Instant::now();
        // NEED-004: ONLY the boot rebuild restores the dump (`restore_once`): a runtime rebuild
        // (consolidation, recalibration) must rebuild from the vectors it is handed (N4-1).
        let allow_restore = backend
            .restore_once
            .swap(false, std::sync::atomic::Ordering::SeqCst);
        let restore_attempt = if allow_restore {
            backend.try_restore(items)
        } else {
            Ok(None)
        };
        match restore_attempt {
            Ok(Some(inner)) => {
                *backend.inner.write().unwrap() = Some(inner);
                let replay = backend.journal.lock().unwrap().take().unwrap_or_default();
                if !replay.is_empty() {
                    tracing::info!(
                        writes = replay.len(),
                        "index cache: replaying writes that arrived during the restore"
                    );
                    for (key, value) in replay {
                        match value {
                            Some(embedding) => backend.insert(&key, &embedding)?,
                            None => backend.remove(&key)?,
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
        *backend.codebook.write().unwrap() = Some(new_codebook.clone());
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
        // `parallel_insert` (Rayon over the same `insert`, which takes `&backend`), and its own doc says the number of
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
        if let Some(dir) = backend.cache_dir() {
            let dim = items.first().map(|(_, e)| e.len()).unwrap_or(0);
            let hashes: HashMap<String, u64> = items
                .iter()
                .map(|(k, e)| (k.clone(), vector_hash(e)))
                .collect();
            HnswBackend::save_cache(&hnsw, &dir, &new_inner.id_to_key, &hashes, dim);
        }
        new_inner.hnsw = Some(hnsw);

        *backend.inner.write().unwrap() = Some(new_inner);

        // Close the journal and replay it against the index just installed. Taken AFTER the swap, so a write arriving
        // during the replay lands in the new index directly (the journal is `None` again) and cannot be lost either.
        let replay = backend.journal.lock().unwrap().take().unwrap_or_default();
        if !replay.is_empty() {
            tracing::info!(
                writes = replay.len(),
                "index rebuild: replaying writes that arrived during the build"
            );
            for (key, value) in replay {
                match value {
                    Some(embedding) => backend.insert(&key, &embedding)?,
                    None => backend.remove(&key)?,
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
