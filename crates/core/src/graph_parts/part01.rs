use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write as IoWrite;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, RwLock};

use petgraph::graph::{DiGraph, NodeIndex};
use petgraph::visit::EdgeRef;

use crate::error::Result;

/// Serialization snapshot for persisting the graph to JSON.
///
/// `petgraph`'s `DiGraph` does not directly implement `Serialize`, so we
/// manually project the graph into a plain node-list / edge-list shape that
/// is trivially serializable and losslessly reconstructable.
#[derive(serde::Serialize, serde::Deserialize)]
struct GraphSnapshot {
    /// Concept strings ordered by their position in the nodes vec (the
    /// position is used as the node index when reconstructing the graph).
    nodes: Vec<String>,
    /// `(source_pos, target_pos, weight)` triples — positions are indices
    /// into `nodes` above.
    edges: Vec<(usize, usize, u32)>,
}

/// Thread-safe keyword co-occurrence graph.
///
/// Persisted as JSON (via an explicit node-list/edge-list snapshot type,
/// mirroring the reference design) at `<data_dir>/concept-graph.json`.
pub struct ConceptGraph {
    /// Graph + key<->node-index maps, behind a single lock for interior
    /// mutability (methods below take `&self`, matching
    /// [`crate::vector::VectorBackend`]'s shared-reference style).
    inner: RwLock<GraphInner>,
    /// Path this graph is saved to / loaded from.
    save_path: PathBuf,
    /// F05c (Opus full-codebase review 2026-12-16): true while a rebuild is in flight — every
    /// index/remove is recorded in `rebuild_journal` (inside the SAME write-lock section as the
    /// graph mutation, so nothing can slip between the check and the swap) and replayed onto the
    /// new graph before it is installed.
    rebuilding: AtomicBool,
    rebuild_journal: Mutex<Vec<RebuildOp>>,
}

/// One write recorded while a rebuild is in flight (F05c).
enum RebuildOp {
    Index(String, Vec<String>),
    Remove(String, Vec<String>),
}

/// Mutable inner state: the graph itself plus a concept-string -> node-index
/// map for O(1) lookups on insert/query.
struct GraphInner {
    graph: DiGraph<String, u32>,
    node_map: HashMap<String, NodeIndex>,
    /// spec-05 R5: concept -> number of live items currently containing it.
    ///
    /// Maintained alongside the edges because "how many items contain c" is
    /// not recoverable from the graph once edges are capped by the max-df
    /// rule (a concept above the threshold intentionally has *no* edges, so
    /// its document frequency cannot be read back off the graph). Needed both
    /// to enforce the threshold on insert and to release a retired hub back
    /// into pairing if the corpus later makes it rare again.
    df: HashMap<String, u32>,
    /// spec-05 R2's rule, applied at INDEX time as well as extraction time:
    /// a concept appearing in more than this fraction of live items is not
    /// paired. See [`MAX_DF_FRACTION`].
    live_items: u32,
    /// spec-05 R5's absolute guard, for small corpora where a fraction alone
    /// is unstable. See [`MAX_DF_ABSOLUTE`].
    max_df: u32,
}

impl GraphInner {
    /// Document-frequency threshold for this corpus: the larger of the
    /// absolute floor and the fraction of live items.
    ///
    /// The absolute floor matters when `live_items` is small: 20% of 8 items
    /// is 1, which would retire almost everything. The fraction matters once
    /// the corpus is large, where the floor alone would be far too permissive.
    fn df_cap(&self) -> u32 {
        let frac = (self.live_items as f64 * MAX_DF_FRACTION).floor() as u32;
        frac.max(self.max_df)
    }

    /// Whether `concept` is currently too common to be paired.
    fn is_retired_hub(&self, concept: &str) -> bool {
        self.df.get(concept).copied().unwrap_or(0) > self.df_cap()
    }
}
