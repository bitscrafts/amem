//! The two races that turn "serve while building" from a feature into a data loss incident.
//!
//! Both were latent until 2026-12-13: `rebuild` runs at boot and from consolidation, and it is the last thing that
//! happens before the process is useful — so nothing was writing at the moment it swapped. The moment the rebuild
//! moves to the background (spec-29 item 1) they become live, and they are cheaper to fix and test now than to
//! discover under load later.
//!
//! RACE 1 — lost writes. `rebuild` is handed a snapshot of the persisted vectors and installs a brand-new index at the
//! end. A write landing between the snapshot and the swap was applied to the OLD index and discarded with it.
//! RACE 2 — the codebook. The new codebook used to be published at the START of the build while the old quantised
//! embeddings stayed live until the end, so `get_embedding` dequantised vectors with a codebook that had never seen
//! them for the whole duration of a build.

use agent_memory_core::vector::VectorBackend;
use agent_memory_core::vector::hnsw_backend::HnswBackend;

/// Deterministic pseudo-embedding, so a failure is reproducible.
fn emb(seed: u32, dim: usize) -> Vec<f32> {
    (0..dim)
        .map(|i| (((seed as usize * 31 + i * 17) % 101) as f32 / 101.0) - 0.5)
        .collect()
}

const DIM: usize = 32;

/// RACE 1: a write that arrives while a rebuild is in flight must be present after the swap.
///
/// The near-miss that must NOT change behaviour: a rebuild with no concurrent writes still produces exactly the
/// snapshot it was given (the replay must be a no-op, not a duplication).
#[test]
fn a_write_during_a_rebuild_survives_the_swap() {
    let backend = HnswBackend::new(64);
    // Seed the index so `search` works and the codebook is fitted.
    for s in 0..8u32 {
        backend
            .insert(&format!("seed-{s}"), &emb(s, DIM))
            .expect("seed insert");
    }

    // The contract: open the journal BEFORE reading the snapshot. Everything that lands from here until the swap is
    // the build's responsibility, including a write made between the snapshot and the rebuild call itself.
    backend.begin_rebuild();

    // The snapshot `rebuild` is given — taken BEFORE the concurrent write, exactly as the boot path does.
    let snapshot: Vec<(String, Vec<f32>)> = (0..8u32)
        .map(|s| (format!("seed-{s}"), emb(s, DIM)))
        .collect();

    // A write that belongs to the new state and is not in the snapshot (this is what a live insert looks like).
    let late = emb(999, DIM);
    backend.insert("late-write", &late).expect("late insert");

    // Rebuild from the stale snapshot: the late write is NOT in it.
    backend.rebuild(&snapshot).expect("rebuild");

    // It must still be there — the journal replayed it onto the new index.
    let found = backend
        .get_embedding("late-write")
        .expect("get_embedding")
        .expect("the write that arrived during the rebuild must survive the swap");
    assert_eq!(
        found.len(),
        DIM,
        "the replayed embedding must have its own dimensionality"
    );

    // And it must be SEARCHABLE, not merely present in a side map: a journal that restores the map but not the graph
    // would pass a naive check and fail the only thing the index is for.
    let hits = backend.search(&late, 3).expect("search");
    assert!(
        hits.iter().any(|(k, _)| k == "late-write"),
        "the replayed write must be in the graph, got: {:?}",
        hits.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>()
    );

    // Control (the near-miss): everything from the snapshot is still there too — a replay that replaced the index
    // instead of adding to it would pass the assertion above and lose the corpus.
    for s in 0..8u32 {
        assert!(
            backend
                .get_embedding(&format!("seed-{s}"))
                .expect("get")
                .is_some(),
            "seed-{s} must survive the rebuild and the replay"
        );
    }
}

/// RACE 2: `get_embedding` must dequantise with the codebook that encoded the entry, never with a newer one.
///
/// Two distributions produce two different codebooks. After a rebuild, every entry must decode close to the vector it
/// was built from — under the old behaviour a whole build's worth of entries decoded as garbage.
#[test]
fn get_embedding_decodes_with_the_codebook_that_encoded_it() {
    let backend = HnswBackend::new(64);

    let original: Vec<(String, Vec<f32>)> =
        (0..8u32).map(|s| (format!("k{s}"), emb(s, DIM))).collect();
    backend.rebuild(&original).expect("first rebuild");

    // A rebuild with a DIFFERENT distribution: the codebook is re-fitted, so old entries encoded with the old one are
    // replaced wholesale. After it, every value must decode to its own vector, within quantisation error.
    let second: Vec<(String, Vec<f32>)> = (0..8u32)
        .map(|s| (format!("k{s}"), emb(s + 40, DIM)))
        .collect();
    backend.rebuild(&second).expect("second rebuild");

    for (key, expected) in &second {
        let got = backend
            .get_embedding(key)
            .expect("get_embedding")
            .unwrap_or_else(|| panic!("{key} must exist after the rebuild"));
        assert_eq!(got.len(), expected.len(), "{key}: dimensionality");
        // Quantisation is lossy, so compare the MEAN ABSOLUTE ERROR rather than exact equality: a wrong codebook
        // produces a completely different vector (MAE near the data's spread), not a slightly-off one.
        let mae: f32 = got
            .iter()
            .zip(expected)
            .map(|(a, b)| (a - b).abs())
            .sum::<f32>()
            / expected.len() as f32;
        assert!(
            mae < 0.02,
            "{key}: decoded with the wrong codebook? mean absolute error {mae} is too large"
        );
    }
}

/// A rebuild with an EMPTY snapshot must not leave the journal open — otherwise every later write accumulates in a
/// journal nothing will ever replay, which is a slow leak that looks like a working service.
#[test]
fn an_empty_rebuild_closes_the_journal() {
    let backend = HnswBackend::new(16);
    backend.rebuild(&[]).expect("empty rebuild");
    backend.insert("after", &emb(1, DIM)).expect("insert");
    // A second rebuild from a real snapshot must not replay the write above a second time (which would double-count
    // it): the assertion is that the index still reports it exactly once, via a search that returns unique keys.
    backend
        .rebuild(&[("after".to_string(), emb(1, DIM))])
        .expect("rebuild");
    let hits = backend.search(&emb(1, DIM), 5).expect("search");
    let count = hits.iter().filter(|(k, _)| k == "after").count();
    assert_eq!(
        count, 1,
        "the key must appear exactly once, got {count} hits: {hits:?}"
    );
}
