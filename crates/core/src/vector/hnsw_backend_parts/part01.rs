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
