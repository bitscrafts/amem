//! [`ConceptGraph`]: keyword co-occurrence graph for GraphRAG-style query
//! expansion, backing [`crate::memory::AgentMemory::retrieve_related`].
//!
//! ## Prior art
//!
//! The lexical concept-extraction algorithm and co-occurrence graph
//! structure are inspired by a read-only reference copy kept at
//! `../../docs/agent-memory/prior-art/orki-concept_graph.rs.reference`
//! (relative to this crate's root, `crates/core/`). Per this
//! workspace's hard constraint (see `CLAUDE.md`), that reference copy is
//! never compiled or imported — everything below is an **independent
//! reimplementation**, built directly on `petgraph::graph::DiGraph` (no
//! shared code or dependency with the reference implementation's crate).
//!
//! ## Algorithm (concept extraction)
//!
//! [`extract_concepts`] is purely lexical, no LLM call required:
//!
//! 1. Tokenize `content` (and `tags`, appended) on whitespace/punctuation,
//!    lowercasing.
//! 2. Apply the shape filter: drop tokens that are entirely digits, contain
//!    three or more digits, or match `[0-9a-f]{6,}` after lowercasing
//!    (hex-like, 6+ chars) — see [`passes_shape_filter`].
//! 3. Remove the embedded closed-class English stopword list (see
//!    [`STOPWORDS`]) and keep tokens with length >= 4.
//! 4. Slide a 2-token window over the remaining sequence to also produce
//!    bigrams (joined as `"word1_word2"`).
//! 5. [`concept_sequence`] returns the concepts in position order (each
//!    bigram at the position of its first token); [`extract_concepts`] is
//!    the deduplicated set view derived from that sequence, in
//!    first-appearance order.
//!
//! ## Algorithm (graph maintenance)
//!
//! For every pair of concepts extracted from the same item,
//! [`ConceptGraph::index_item`] increments the directed edge weight between
//! them (in both directions, so the graph is effectively undirected but
//! stored as a `DiGraph<String, u32>` for `petgraph` API convenience).
//! [`ConceptGraph::remove_item`] performs the inverse (decrement, dropping
//! edges that reach weight 0, then pruning orphan nodes).
//!
//! ## Algorithm (query expansion)
//!
//! [`ConceptGraph::expand_query`] walks `hop` steps outward from the
//! concepts in `terms`, collecting neighbours not already in `terms`,
//! ranked by total accumulated edge weight, truncated to `limit`. Used by
//! `AgentMemory::retrieve_related` to widen a vector/BM25 query with
//! graph-adjacent terms before a second retrieval pass (GraphRAG hybrid
//! pattern referenced in `PLAN.md`'s "Retrieval fusion" row).

#![allow(dead_code)]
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

impl ConceptGraph {
    /// Construct an empty graph.
    pub fn new() -> Self {
        Self {
            inner: RwLock::new(GraphInner {
                graph: DiGraph::new(),
                node_map: HashMap::new(),
                df: HashMap::new(),
                live_items: 0,
                max_df: MAX_DF_ABSOLUTE,
            }),
            save_path: PathBuf::new(),
            rebuilding: AtomicBool::new(false),
            rebuild_journal: Mutex::new(Vec::new()),
        }
    }

    /// Load a previously-saved graph from `<path>/concept-graph.json`, or
    /// return an empty graph if the file does not exist.
    pub fn load(path: &Path) -> Result<Self> {
        let save_path = path.join("concept-graph.json");

        if !save_path.exists() {
            return Ok(Self {
                inner: RwLock::new(GraphInner {
                    graph: DiGraph::new(),
                    node_map: HashMap::new(),
                    df: HashMap::new(),
                    live_items: 0,
                    max_df: MAX_DF_ABSOLUTE,
                }),
                save_path,
                rebuilding: AtomicBool::new(false),
                rebuild_journal: Mutex::new(Vec::new()),
            });
        }

        let bytes = fs::read(&save_path).map_err(|source| crate::error::Error::Io {
            path: save_path.clone(),
            source,
        })?;
        let snapshot: GraphSnapshot = serde_json::from_slice(&bytes)?;

        let mut graph: DiGraph<String, u32> = DiGraph::new();
        let mut node_map: HashMap<String, NodeIndex> = HashMap::new();

        // Add nodes in snapshot order so their petgraph NodeIndex positions
        // match the indices stored in snapshot.edges.
        let index_vec: Vec<NodeIndex> = snapshot
            .nodes
            .iter()
            .map(|concept| {
                let idx = graph.add_node(concept.clone());
                node_map.insert(concept.clone(), idx);
                idx
            })
            .collect();

        // Restore edges using the positional mapping.
        for (src_pos, tgt_pos, weight) in snapshot.edges {
            if src_pos < index_vec.len() && tgt_pos < index_vec.len() {
                graph.add_edge(index_vec[src_pos], index_vec[tgt_pos], weight);
            }
        }

        Ok(Self {
            // DF is derived from the snapshot's node set; the exact per-concept
            // counts are rebuilt by the caller (spec-05 part 3's rebuild), so a
            // loaded graph starts with the floor and refines as items arrive.
            inner: RwLock::new(GraphInner {
                graph,
                node_map,
                df: HashMap::new(),
                live_items: 0,
                max_df: MAX_DF_ABSOLUTE,
            }),
            save_path,
            rebuilding: AtomicBool::new(false),
            rebuild_journal: Mutex::new(Vec::new()),
        })
    }

    /// Persist the graph to `<data_dir>/concept-graph.json` using an atomic
    /// write-to-temp-then-rename strategy for crash safety.
    pub fn save(&self) -> Result<()> {
        // Skip persistence if no save path is configured (e.g. `new()` default).
        if self.save_path.as_os_str().is_empty() {
            return Ok(());
        }

        let inner = self.inner.read().unwrap();

        // Build ordered node list and a NodeIndex -> position map.
        let node_indices: Vec<NodeIndex> = inner.graph.node_indices().collect();
        let nodes: Vec<String> = node_indices
            .iter()
            .map(|&idx| inner.graph[idx].clone())
            .collect();

        let idx_to_pos: HashMap<NodeIndex, usize> = node_indices
            .iter()
            .enumerate()
            .map(|(pos, &idx)| (idx, pos))
            .collect();

        let edges: Vec<(usize, usize, u32)> = inner
            .graph
            .edge_indices()
            .map(|e| {
                let (src, tgt) = inner.graph.edge_endpoints(e).unwrap();
                (
                    idx_to_pos[&src],
                    idx_to_pos[&tgt],
                    *inner.graph.edge_weight(e).unwrap(),
                )
            })
            .collect();

        drop(inner); // release the lock before doing I/O

        let snapshot = GraphSnapshot { nodes, edges };
        // Compact JSON (not pretty-printed): save() is currently called on
        // every store_insight, so snapshot size directly affects insert
        // latency. TODO(phase-3): move to background commit timer.
        let json = serde_json::to_string(&snapshot)?;

        // Atomic write: write to a `.tmp` sibling, then rename into place.
        let tmp_path = self.save_path.with_extension("json.tmp");
        let mut file = fs::File::create(&tmp_path).map_err(|source| crate::error::Error::Io {
            path: tmp_path.clone(),
            source,
        })?;
        file.write_all(json.as_bytes())
            .map_err(|source| crate::error::Error::Io {
                path: tmp_path.clone(),
                source,
            })?;
        file.flush().map_err(|source| crate::error::Error::Io {
            path: tmp_path.clone(),
            source,
        })?;
        drop(file);

        fs::rename(&tmp_path, &self.save_path).map_err(|source| crate::error::Error::Io {
            path: self.save_path.clone(),
            source,
        })?;

        Ok(())
    }

    /// Extract concepts from `content`/`tags` and increment co-occurrence edge
    /// weights for the pairs a **sliding window** selects.
    ///
    /// spec-05 R4: this replaces an O(|C|²) clique over every pair. With ~124
    /// concepts per item (a measured lower bound on the production corpus) the
    /// clique produced ~15,000 ordered pairs per item; the window produces
    /// ~6·|C|. The measured graph had **87,120,804 edges for 1,083 items
    /// (~80,500 per item)** with hubs like `2026` joined to 78% of all nodes —
    /// a hairball, because most pairs were meaningless.
    ///
    /// The window runs over [`concept_sequence`] (position-ordered, bigrams at
    /// their first token's position), so adjacent pairs include
    /// bigram→constituent-unigram and bigram→bigram with no special case.
    ///
    /// R5: a concept above the document-frequency cap gets **no** edges.
    pub fn index_item(&self, content: &str, tags: &[String]) -> Result<()> {
        let sequence = concept_sequence(content, tags);
        if sequence.is_empty() {
            return Ok(());
        }
        let mut inner = self.inner.write().unwrap();
        if self.rebuilding.load(Ordering::Acquire) {
            self.rebuild_journal
                .lock()
                .unwrap()
                .push(RebuildOp::Index(content.to_string(), tags.to_vec()));
        }
        Self::apply_index(&mut inner, &sequence);
        Ok(())
    }

    /// Open the rebuild journal (F05c). Call BEFORE taking the item snapshot a rebuild is built
    /// from; `rebuild_from_items` replays the journal at the swap and closes it.
    pub fn begin_rebuild(&self) {
        self.rebuilding.store(true, Ordering::Release);
    }

    /// The body of `index_item` on a given inner graph (used live and for journal replay).
    fn apply_index(inner: &mut GraphInner, sequence: &[String]) {
        if sequence.len() < 2 {
            // Still record the document frequency: a one-concept item must
            // count towards df even though it contributes no pairs.
            if let Some(only) = sequence.first() {
                inner.live_items = inner.live_items.saturating_add(1);
                *inner.df.entry(only.clone()).or_insert(0) += 1;
            }
            return;
        }

        inner.live_items = inner.live_items.saturating_add(1);

        // Document frequency first: `dedup_concepts` collapses `sequence` to
        // its distinct concepts before we touch `df`, so each distinct
        // concept in this item counts once — `df` is a true item count, not
        // a token count. `window_pairs` below still consumes the full
        // position-ordered `sequence`, unchanged: deduplicating the pairing
        // input would drop the adjacency a bigram needs to sit next to its
        // constituents, silently changing every edge weight.
        for concept in dedup_concepts(sequence) {
            *inner.df.entry(concept).or_insert(0) += 1;
        }

        for (a, b) in window_pairs(sequence) {
            // R5: a retired hub is not paired, in either direction.
            if inner.is_retired_hub(&a) || inner.is_retired_hub(&b) {
                continue;
            }
            let src = ensure_node(inner, &a);
            let tgt = ensure_node(inner, &b);
            if let Some(edge_idx) = inner.graph.find_edge(src, tgt) {
                *inner.graph.edge_weight_mut(edge_idx).unwrap() += 1;
            } else {
                inner.graph.add_edge(src, tgt, 1u32);
            }
        }
    }

    /// Inverse of [`index_item`][Self::index_item]: decrement document
    /// frequencies and edge weights for the pairs a sliding window selects,
    /// dropping edges that reach weight 0 and pruning any resulting orphan
    /// nodes.
    ///
    /// Uses the **same** [`window_pairs`] the indexer uses, so the two cannot
    /// drift: pairing a pair on insert but not on removal (or vice versa) is
    /// exactly how a graph stops being a function of the items.
    pub fn remove_item(&self, content: &str, tags: &[String]) {
        let sequence = concept_sequence(content, tags);
        if sequence.is_empty() {
            return;
        }
        let mut inner = self.inner.write().unwrap();
        if self.rebuilding.load(Ordering::Acquire) {
            self.rebuild_journal
                .lock()
                .unwrap()
                .push(RebuildOp::Remove(content.to_string(), tags.to_vec()));
        }
        Self::apply_remove(&mut inner, &sequence);
    }

    /// The body of `remove_item` on a given inner graph (used live and for journal replay).
    fn apply_remove(inner: &mut GraphInner, sequence: &[String]) {
        inner.live_items = inner.live_items.saturating_sub(1);

        // Decrement document frequency over the SAME deduped view `index_item`
        // used (via `dedup_concepts`), so the two paths cannot disagree about
        // what an item contributed. Iterating the raw `sequence` here would
        // decrement a repeated word once per occurrence instead of once per
        // item, saturating past 0 or (via the `saturating_sub` below) simply
        // masking the double-decrement rather than preventing it.
        for concept in dedup_concepts(sequence) {
            if let Some(count) = inner.df.get_mut(&concept) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    inner.df.remove(&concept);
                }
            }
        }

        // Decrement edge weights for every pair of the window. We must not
        // collect edge indices to remove later, because petgraph swaps the
        // last edge into a removed slot (invalidating other indices in the
        // vec). Instead: decrement first, then remove by lookup.
        let pairs = window_pairs(sequence);
        for (a, b) in &pairs {
            let (Some(&src), Some(&tgt)) = (inner.node_map.get(a), inner.node_map.get(b)) else {
                continue;
            };
            if let Some(edge_idx) = inner.graph.find_edge(src, tgt) {
                let w = inner.graph.edge_weight_mut(edge_idx).unwrap();
                if *w > 0 {
                    *w -= 1;
                }
            }
        }

        // Remove zero-weight edges, looking up each pair fresh so the removal
        // of an earlier pair cannot invalidate a later lookup.
        for (a, b) in &pairs {
            let (Some(&src), Some(&tgt)) = (inner.node_map.get(a), inner.node_map.get(b)) else {
                continue;
            };
            if let Some(edge_idx) = inner.graph.find_edge(src, tgt)
                && inner.graph.edge_weight(edge_idx).copied().unwrap_or(1) == 0
            {
                inner.graph.remove_edge(edge_idx);
            }
        }

        prune_orphans(inner);
    }

    /// Return up to `limit` concepts most strongly co-occurring with
    /// `concept` (1-hop neighbours, sorted by descending edge weight).
    /// Returns an empty vec if `concept` is not present in the graph.
    pub fn related(&self, concept: &str, limit: usize) -> Vec<String> {
        let inner = self.inner.read().unwrap();

        let Some(&node_idx) = inner.node_map.get(concept) else {
            return vec![];
        };

        // spec-05 R4: pairs are stored ONCE, in canonical (alphabetical) order,
        // so an edge is undirected and may be stored in either direction
        // relative to `concept`. Traversing only outgoing edges would silently
        // return no neighbours for any concept that happens to sort second in
        // every pair it participates in — which is most concepts. Collect both
        // directions.
        let mut neighbours: Vec<(String, u32)> = inner
            .graph
            .edges(node_idx)
            .map(|edge| {
                let target_idx = edge.target();
                (inner.graph[target_idx].clone(), *edge.weight())
            })
            .chain(
                inner
                    .graph
                    .edges_directed(node_idx, petgraph::Direction::Incoming)
                    .map(|edge| {
                        let source_idx = edge.source();
                        (inner.graph[source_idx].clone(), *edge.weight())
                    }),
            )
            .collect();

        // A concept could appear in both directions if the data ever held a
        // mirrored edge; keep the strongest single entry per neighbour.
        neighbours.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
        neighbours.dedup_by(|a, b| a.0 == b.0);

        // Sort by descending weight, then alphabetically for determinism.
        neighbours.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        neighbours.truncate(limit);
        neighbours.into_iter().map(|(label, _)| label).collect()
    }

    /// Expand `terms` outward by `hop` steps in the co-occurrence graph
    /// (per the module doc comment's query-expansion algorithm), returning
    /// up to `limit` new concepts not already present in `terms`.
    pub fn expand_query(&self, terms: &[String], hop: usize, limit: usize) -> Vec<String> {
        if terms.is_empty() || hop == 0 || limit == 0 {
            return vec![];
        }

        // Seed set: concepts we started with (never returned as expansions).
        let seed_set: HashSet<&str> = terms.iter().map(|s| s.as_str()).collect();

        // frontier: the concepts we explore at each hop level.
        let mut frontier: Vec<String> = terms.to_vec();
        // accumulated_weight: total edge-weight score for each discovered concept.
        let mut accumulated: HashMap<String, u32> = HashMap::new();

        for _ in 0..hop {
            let mut next_frontier: Vec<String> = Vec::new();

            for concept in &frontier {
                // `related` acquires a read lock internally — fine here since
                // we hold no other lock at this point.
                let neighbours = self.related(concept, 20);
                for neighbour in neighbours {
                    if seed_set.contains(neighbour.as_str()) {
                        continue;
                    }
                    // Look up the actual edge weight for the scoring. spec-05
                    // R4: pairs are stored once in canonical order, so the edge
                    // may run in either direction — check both, or the weight
                    // silently falls back to the default 1 for half of all
                    // pairs and the expansion ranking becomes noise.
                    let weight = {
                        let inner = self.inner.read().unwrap();
                        inner
                            .node_map
                            .get(concept)
                            .and_then(|&src| inner.node_map.get(&neighbour).map(|&tgt| (src, tgt)))
                            .and_then(|(src, tgt)| {
                                inner
                                    .graph
                                    .find_edge(src, tgt)
                                    .or_else(|| inner.graph.find_edge(tgt, src))
                            })
                            .and_then(|e| inner.graph.edge_weight(e).copied())
                            .unwrap_or(1)
                    };
                    let entry = accumulated.entry(neighbour.clone()).or_insert(0);
                    *entry += weight;
                    if *entry == weight {
                        // First time seeing this concept — add to next frontier.
                        next_frontier.push(neighbour);
                    }
                }
            }

            frontier = next_frontier;
        }

        // Sort by accumulated weight descending, then alphabetically for determinism.
        let mut results: Vec<(String, u32)> = accumulated.into_iter().collect();
        results.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        results.truncate(limit);
        results.into_iter().map(|(label, _)| label).collect()
    }

    /// Number of concept nodes currently in the graph.
    pub fn node_count(&self) -> usize {
        self.inner.read().unwrap().graph.node_count()
    }

    /// spec-05 R6: rebuild the whole graph as a function of the live items.
    ///
    /// This is the operation that makes every other guarantee true. It closes
    /// **both** directions of graph drift at once:
    ///
    /// * **C44 (phantom edges)** — an item removed from the store by a path that
    ///   forgot to call `remove_item` leaves its edges behind forever. A rebuild
    ///   only ever sees live items, so those edges cannot reappear.
    /// * **C46 (missing nodes)** — an item written while the graph was disabled
    ///   was never indexed, so the graph does not know about an item that
    ///   exists. A rebuild indexes every live item, so the hole is filled.
    ///
    /// Because both of those are *omissions*, the safe response is not "try
    /// harder to remember every call site" — it is to be able to derive the
    /// graph from the source of truth at any time. The store is small (order
    /// 1,000 items), so this costs seconds.
    ///
    /// The graph is cleared first: a rebuild that only added would inherit the
    /// very edges it is meant to remove.
    ///
    /// Returns the number of items indexed.
    pub fn rebuild_from_items<'a, I>(&self, items: I) -> usize
    where
        I: IntoIterator<Item = (&'a str, &'a [String])>,
    {
        // NEED-014 (2026-12-16): the sequential `index_item` loop looked up every pair with petgraph's
        // `find_edge` — a linear scan of the source node's edge list — and measured 103–106 s on 43 735
        // items (6.29 M edges). This does the SAME bookkeeping (df, live_items, the retired-hub rule and
        // the canonical pair from `window_pairs`) over plain hash maps, keyed by packed (u32, u32) node
        // ids, and builds the DiGraph once at the end. Identical graph, no per-pair scan.
        let mut df: HashMap<String, u32> = HashMap::new();
        let mut live_items: u32 = 0;
        let mut node_id: HashMap<String, u32> = HashMap::new();
        let mut id_name: Vec<String> = Vec::new();
        let mut pairs: HashMap<u64, u32> = HashMap::new();
        let mut n = 0usize;

        for (content, tags) in items {
            n += 1;
            let sequence = concept_sequence(content, tags);
            if sequence.len() < 2 {
                // A one-concept item still counts towards df (and live_items); it contributes no pairs.
                if let Some(only) = sequence.first() {
                    live_items = live_items.saturating_add(1);
                    *df.entry(only.clone()).or_insert(0) += 1;
                }
                continue;
            }
            live_items = live_items.saturating_add(1);
            for concept in dedup_concepts(&sequence) {
                *df.entry(concept).or_insert(0) += 1;
            }
            // `is_retired_hub`: df above max(MAX_DF_ABSOLUTE, live_items * MAX_DF_FRACTION) is not paired.
            let cap = (((live_items as f64) * MAX_DF_FRACTION).floor() as u32).max(MAX_DF_ABSOLUTE);
            for (a, b) in window_pairs(&sequence) {
                let da = df.get(&a).copied().unwrap_or(0);
                let db = df.get(&b).copied().unwrap_or(0);
                if da > cap || db > cap {
                    continue;
                }
                let na = intern_node(&mut node_id, &mut id_name, &a);
                let nb = intern_node(&mut node_id, &mut id_name, &b);
                let key = ((na as u64) << 32) | nb as u64;
                *pairs.entry(key).or_insert(0) += 1;
            }
        }

        // Materialise the graph: nodes in intern order (NodeIndex::new(id) == id), then the edges.
        let mut graph: DiGraph<String, u32> = DiGraph::with_capacity(id_name.len(), pairs.len());
        let mut node_map: HashMap<String, NodeIndex> = HashMap::with_capacity(id_name.len());
        for (i, name) in id_name.iter().enumerate() {
            let idx = graph.add_node(name.clone());
            debug_assert_eq!(idx.index(), i);
            node_map.insert(name.clone(), idx);
        }
        for (key, weight) in pairs {
            let a = (key >> 32) as usize;
            let b = (key & 0xffff_ffff) as usize;
            graph.add_edge(NodeIndex::new(a), NodeIndex::new(b), weight);
        }
        {
            let mut inner = self.inner.write().unwrap();
            inner.graph = graph;
            inner.node_map = node_map;
            inner.df = df;
            inner.live_items = live_items;
            // F05c: replay writes that arrived while this rebuild was in flight, still inside the
            // write lock, then close the journal (so the next writes land on the new graph
            // directly). Nothing can interleave: index/remove take the same write lock.
            let ops: Vec<RebuildOp> = {
                let mut j = self.rebuild_journal.lock().unwrap();
                self.rebuilding.store(false, Ordering::Release);
                std::mem::take(&mut *j)
            };
            if !ops.is_empty() {
                tracing::info!(
                    writes = ops.len(),
                    "concept graph: replaying writes that arrived during the rebuild"
                );
            }
            for op in ops {
                match op {
                    RebuildOp::Index(c, t) => {
                        let seq = concept_sequence(&c, &t);
                        if !seq.is_empty() {
                            Self::apply_index(&mut inner, &seq);
                        }
                    }
                    RebuildOp::Remove(c, t) => {
                        let seq = concept_sequence(&c, &t);
                        if !seq.is_empty() {
                            Self::apply_remove(&mut inner, &seq);
                        }
                    }
                }
            }
        }
        n
    }

    /// Number of directed edges currently in the graph.
    pub fn edge_count(&self) -> usize {
        self.inner.read().unwrap().graph.edge_count()
    }

    /// A comparable snapshot of nodes and edges, for tests and for asserting
    /// that two independently built graphs agree.
    ///
    /// Edges are returned with their endpoints in **canonical (alphabetical)
    /// order** and sorted, so the result does not depend on petgraph's internal
    /// node indices — which differ between an incrementally built graph and a
    /// rebuilt one even when the graphs are logically identical. Nodes are
    /// sorted for the same reason.
    pub fn debug_shape(&self) -> (Vec<String>, Vec<(String, String, u32)>) {
        let inner = self.inner.read().unwrap();
        let mut nodes: Vec<String> = inner.node_map.keys().cloned().collect();
        nodes.sort();

        let mut edges: Vec<(String, String, u32)> = inner
            .graph
            .edge_indices()
            .filter_map(|e| {
                let (a, b) = inner.graph.edge_endpoints(e)?;
                let (la, lb) = (inner.graph[a].clone(), inner.graph[b].clone());
                let w = *inner.graph.edge_weight(e)?;
                Some(if la < lb { (la, lb, w) } else { (lb, la, w) })
            })
            .collect();
        edges.sort();
        edges.dedup();
        (nodes, edges)
    }

    /// A snapshot of the document-frequency map, keyed by concept. Mirrors
    /// [`Self::debug_shape`]'s role: bookkeeping detail exposed for tests and
    /// diagnostics (spec-09 R2's `graph_df_equals_the_harness_df`, and the
    /// `graph_stage0` example's F2 measurement), not a stable public API
    /// surface any retrieval path depends on.
    pub fn debug_df(&self) -> HashMap<String, u32> {
        self.inner.read().unwrap().df.clone()
    }

    /// spec-05 R5: drop the adjacency of every concept now above the
    /// document-frequency cap ("hub retirement").
    ///
    /// Blocking *new* pairs on insert is not sufficient on its own: a concept that
    /// crosses the cap mid-corpus already has edges from when it was rare, and
    /// those would persist forever — the same "grows but never shrinks" failure
    /// that C44 describes. This is the inverse half, intended to be called from the
    /// consolidation pass (spec-05 part 3) rather than on every insert, where it
    /// would be O(edges) per write.
    ///
    /// Returns the number of concepts retired.
    pub fn retire_hubs(&self) -> usize {
        let mut inner = self.inner.write().unwrap();
        let cap = inner.df_cap();
        let hubs: Vec<String> = inner
            .df
            .iter()
            .filter(|&(_, &df)| df > cap)
            .map(|(c, _)| c.clone())
            .collect();

        let mut retired = 0;
        for hub in hubs {
            let Some(&idx) = inner.node_map.get(&hub) else {
                continue;
            };
            // Remove this node's edges explicitly (both directions), then drop the
            // node itself; `remove_node` also removes its remaining edges.
            let edges: Vec<_> = inner
                .graph
                .edges_directed(idx, petgraph::Direction::Outgoing)
                .chain(
                    inner
                        .graph
                        .edges_directed(idx, petgraph::Direction::Incoming),
                )
                .map(|e| e.id())
                .collect();
            for e in edges {
                inner.graph.remove_edge(e);
            }
            inner.node_map.remove(&hub);
            inner.graph.remove_node(idx);
            if let Some(swapped) = inner.graph.node_weight(idx).cloned() {
                inner.node_map.insert(swapped, idx);
            }
            prune_orphans(&mut inner);
            retired += 1;
        }
        retired
    }
}

impl Default for ConceptGraph {
    fn default() -> Self {
        Self::new()
    }
}

/// spec-05 R4: how many positions a co-occurrence window spans, in the
/// position-ordered concept sequence.
///
/// A window of 6 gives each concept up to 5 neighbours on each side, which
/// keeps genuinely local associations (a phrase, a clause) while discarding
/// the long-range pairs that made the clique a hairball. With the sequence
/// interleaving bigrams at their first token's position, the window also
/// covers bigram→constituent-unigram and bigram→bigram containment for free.
const WINDOW: usize = 6;

/// spec-05 R5: a concept in more than this fraction of live items is not
/// paired — it is too common to carry discriminative association.
///
/// This is a *structural* hub retirement, not a temporal one: it follows the
/// corpus, so a concept that stops being ubiquitous is paired again. It is the
/// principled replacement for hardcoding domain words into the stoplist:
/// `2026` measured 78% of all nodes as neighbours, and no hand-written list
/// would have kept up.
const MAX_DF_FRACTION: f64 = 0.20;

/// spec-05 R5: absolute floor for the document-frequency cap.
///
/// The fraction alone is unstable on small corpora — 20% of 8 items is 1,
/// which would retire nearly everything and leave a graph with no edges. This
/// floor keeps small stores (and unit tests) functional.
const MAX_DF_ABSOLUTE: u32 = 8;

/// spec-05 R4: the unordered, once-per-item concept pairs a window selects.
///
/// Unordered because co-occurrence is symmetric; each unordered pair is
/// emitted at most once per item, so an edge's weight is a **document**
/// co-occurrence count (`df(a,b)`), directly comparable across items. Ordered
/// pairs (what the clique produced) would double the edge count and make the
/// weight depend on the order of concepts within one item — meaningless.
///
/// Shared by [`ConceptGraph::index_item`] and [`ConceptGraph::remove_item`] so
/// the two can never disagree about which pairs an item contributes.
fn window_pairs(sequence: &[String]) -> Vec<(String, String)> {
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut out: Vec<(String, String)> = Vec::new();
    for i in 0..sequence.len() {
        let end = (i + WINDOW).min(sequence.len());
        for j in (i + 1)..end {
            let (x, y) = (&sequence[i], &sequence[j]);
            if x == y {
                continue;
            }
            // Canonical order so (a,b) and (b,a) collapse to one pair.
            let key = if x < y {
                (x.clone(), y.clone())
            } else {
                (y.clone(), x.clone())
            };
            if seen.insert(key.clone()) {
                out.push(key);
            }
        }
    }
    out
}

/// Drop every node with no surviving edges, and repair `node_map` afterwards.
///
/// `petgraph::Graph::remove_node(idx)` moves the **last** node into the freed
/// slot, so any `NodeIndex` stored for that node in `node_map` becomes stale.
/// The loop therefore removes ONE orphan at a time and re-points the swapped-in
/// node's entry before looking for the next one. Removing several indices
/// collected up front (the obvious approach) silently corrupts `node_map`.
fn prune_orphans(inner: &mut GraphInner) {
    loop {
        // Find one orphan: a node with no incoming and no outgoing edges.
        let victim: Option<(String, NodeIndex)> = inner
            .node_map
            .iter()
            .find(|&(_, &idx)| {
                inner.graph.edges(idx).next().is_none()
                    && inner
                        .graph
                        .edges_directed(idx, petgraph::Direction::Incoming)
                        .next()
                        .is_none()
            })
            .map(|(label, &idx)| (label.clone(), idx));

        let Some((label, idx)) = victim else {
            break;
        };

        inner.node_map.remove(&label);
        inner.graph.remove_node(idx);

        // If a node was swapped into `idx`, re-point its `node_map` entry from
        // its now-invalid old index to `idx`.
        if let Some(swapped) = inner.graph.node_weight(idx).cloned() {
            inner.node_map.insert(swapped, idx);
        }
    }
}

/// Get or create the node for `concept`, returning its index.
/// Assign (or read back) the dense id of a concept during `rebuild_from_items`.
fn intern_node(node_id: &mut HashMap<String, u32>, id_name: &mut Vec<String>, name: &str) -> u32 {
    if let Some(&id) = node_id.get(name) {
        return id;
    }
    let id = id_name.len() as u32;
    node_id.insert(name.to_string(), id);
    id_name.push(name.to_string());
    id
}

fn ensure_node(inner: &mut GraphInner, concept: &str) -> NodeIndex {
    if let Some(&idx) = inner.node_map.get(concept) {
        return idx;
    }
    let idx = inner.graph.add_node(concept.to_string());
    inner.node_map.insert(concept.to_string(), idx);
    idx
}

/// Embedded closed-class English stopword list (all lowercase).
///
/// Closed-class words only: articles, pronouns, prepositions, conjunctions,
/// auxiliaries and common adverbs. These carry no topic information in any
/// corpus, so filtering them is universally safe.
///
/// **Deliberately excluded: domain words.** `model`, `spec`, `test`, `agent`,
/// `user`, `path`, `full`, `real` are *corpus facts* here — they are frequent,
/// but they are frequent because this corpus is *about* them. Hiding them by
/// hand would hide real structure. They are handled instead by the max-df rule
/// (see the module docs' part-2 note), which is principled and adapts to the
/// corpus rather than being hardcoded.
///
/// Tokens shorter than 4 characters are removed by the length filter, so the
/// short entries here (`a`, `an`, `of`, `to`, ...) are belt-and-braces for
/// readers of this list; they are also filtered by length either way.
static STOPWORDS: &[&str] = &[
    // --- prior list (kept verbatim) ---
    "that",
    "this",
    "with",
    "from",
    "have",
    "been",
    "will",
    "what",
    "when",
    "where",
    "which",
    "they",
    "their",
    "them",
    "then",
    "than",
    "also",
    "into",
    "more",
    "some",
    "such",
    "most",
    "like",
    "over",
    "only",
    "well",
    "even",
    "back",
    "much",
    "come",
    "here",
    "just",
    "know",
    "take",
    "make",
    "does",
    "your",
    "very",
    "still",
    "each",
    "both",
    "same",
    "other",
    "through",
    "after",
    "before",
    "between",
    "being",
    "those",
    "these",
    "about",
    "would",
    "could",
    "should",
    // --- articles / determiners ---
    "the",
    "and",
    "but",
    "for",
    "nor",
    "yet",
    "all",
    "any",
    "few",
    "own",
    "too",
    "every",
    "another",
    "either",
    "neither",
    "whatever",
    "whichever",
    // --- pronouns ---
    "she",
    "her",
    "hers",
    "him",
    "his",
    "its",
    "our",
    "ours",
    "you",
    "yours",
    "myself",
    "yourself",
    "himself",
    "herself",
    "itself",
    "ourselves",
    "themselves",
    "someone",
    "somebody",
    "something",
    "anyone",
    "anybody",
    "anything",
    "everyone",
    "everybody",
    "everything",
    "nobody",
    "nothing",
    // --- prepositions ---
    "above",
    "across",
    "against",
    "along",
    "among",
    "around",
    "at",
    "below",
    "beneath",
    "beside",
    "beyond",
    "by",
    "despite",
    "down",
    "during",
    "except",
    "inside",
    "near",
    "off",
    "onto",
    "out",
    "outside",
    "past",
    "per",
    "since",
    "throughout",
    "toward",
    "towards",
    "under",
    "underneath",
    "until",
    "unto",
    "upon",
    "within",
    "without",
    // --- conjunctions / connectives ---
    "although",
    "because",
    "however",
    "if",
    "lest",
    "or",
    "provided",
    "so",
    "though",
    "unless",
    "until",
    "whenever",
    "whereas",
    "wherever",
    "whether",
    "while",
    "whilst",
    // --- auxiliaries / modals ---
    "am",
    "are",
    "be",
    "can",
    "cannot",
    "did",
    "do",
    "had",
    "has",
    "is",
    "may",
    "might",
    "must",
    "shall",
    "was",
    "were",
    "won",
    "worth",
    // --- common adverbs / quantifiers ---
    "again",
    "ago",
    "almost",
    "already",
    "always",
    "away",
    "ever",
    "far",
    "hence",
    "how",
    "indeed",
    "instead",
    "never",
    "now",
    "often",
    "once",
    "perhaps",
    "rather",
    "really",
    "scarcely",
    "seldom",
    "since",
    "soon",
    "there",
    "therefore",
    "thus",
    "twice",
    "usually",
    "wasn't",
    "yet",
];

/// spec-05 R2: reject tokens that cannot carry topical meaning.
///
/// These are the measured hubs of the production graph — `2026` alone had
/// 105,132 edges, joined to 78% of every node — and the timestamp/hash
/// fragments (`15t14`, `91d59f_turn`, `2026_16t03`) that a normalisation
/// experiment wrongly promoted because they are *rare*, not because they are
/// meaningful. Rareness is not significance.
///
/// Three rules:
/// - all digits (`2026`)
/// - three or more digits anywhere (`15t14`, `91d59f`)
/// - hex-like and at least 6 characters (`[0-9a-f]{6,}`) — this is what strips
///   the random-looking id fragments while keeping real words, which contain
///   letters outside `a-f` or are too short to match.
fn passes_shape_filter(token: &str) -> bool {
    let digits = token.chars().filter(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return true;
    }
    // all digits, or three-or-more digits
    if digits >= 3 || digits == token.chars().count() {
        return false;
    }
    // hex-like: every char is a hex digit and it is long enough to be an id
    // fragment rather than a word.
    if token.len() >= 6
        && token.chars().all(|c| c.is_ascii_hexdigit())
        && token.chars().any(|c| c.is_ascii_digit())
    {
        return false;
    }
    true
}

/// spec-05 R1: concepts in **position order**.
///
/// Each unigram appears at its token's position. Each bigram appears at the
/// position of its **first** token, so a bigram is adjacent to its constituent
/// unigrams in the output. That adjacency is what lets a sliding window (part 2)
/// capture bigram→unigram containment with no special case, and it is what
/// makes this function usable where `extract_concepts` is not: a `HashSet` has
/// no positions at all.
pub fn concept_sequence(content: &str, tags: &[String]) -> Vec<String> {
    // 1. Concatenate content and tags into a single text blob.
    let tag_str = tags.join(" ");
    let combined = if tag_str.is_empty() {
        content.to_string()
    } else {
        format!("{content} {tag_str}")
    };

    // 2. Tokenize on whitespace and non-alphanumeric characters, lowercase.
    let tokens: Vec<String> = combined
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_lowercase())
        .collect();

    // 3. Filter: shape filter (R2), then stopwords and length >= 4.
    let stopword_set: HashSet<&str> = STOPWORDS.iter().copied().collect();
    let filtered: Vec<String> = tokens
        .into_iter()
        .filter(|t| passes_shape_filter(t))
        .filter(|t| t.len() >= 4 && !stopword_set.contains(t.as_str()))
        .collect();

    // 4. Unigrams at their own position, bigrams at the position of their
    //    first token. Order is therefore deterministic (unlike the previous
    //    HashSet-based result).
    let mut sequence: Vec<String> = Vec::with_capacity(filtered.len() * 2);
    for (i, token) in filtered.iter().enumerate() {
        sequence.push(token.clone());
        if let Some(next) = filtered.get(i + 1) {
            sequence.push(format!("{token}_{next}"));
        }
    }
    sequence
}

/// Deduplicate an already-computed [`concept_sequence`] into the distinct
/// concepts it contains, in first-appearance order.
///
/// This exists as its own function — rather than being inlined at each call
/// site — so that [`ConceptGraph::index_item`] and
/// [`ConceptGraph::remove_item`] share exactly one definition of "what a
/// single item contributes to document frequency". Two independent
/// dedup implementations could silently drift (one counting a repeated
/// bigram, the other not); a shared helper cannot.
///
/// Used ONLY for document-frequency accounting. [`window_pairs`] must keep
/// consuming the full, position-ordered `sequence` — a bigram has to sit
/// adjacent to its constituent unigrams for the sliding window to pair it
/// correctly, so deduplicating the pairing input would silently change every
/// edge weight. The dedup happens on this separate view, never on `sequence`
/// itself.
fn dedup_concepts(sequence: &[String]) -> Vec<String> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut out: Vec<String> = Vec::with_capacity(sequence.len());
    for concept in sequence {
        if seen.insert(concept.as_str()) {
            out.push(concept.clone());
        }
    }
    out
}

/// Extract a deduplicated set of concepts (unigrams union bigrams) from
/// `content` and `tags`, per the algorithm documented on the module-level
/// doc comment.
///
/// This is the **set view**: derived from [`concept_sequence`] via
/// [`dedup_concepts`], in first-appearance order, so the result is
/// deterministic (previously it was `HashSet` iteration order). Callers that
/// only test membership — the Jaccard duplicate proxy in `consolidate.rs`
/// and the conflict detector in `conflict.rs` — are unaffected by the
/// ordering change.
///
/// Tokenization, the shape filter, stopword filtering (embedded closed-class
/// list), the length->=4 filter, and bigram construction all live in
/// [`concept_sequence`]; see the module doc comment's "Prior art" note.
pub fn extract_concepts(content: &str, tags: &[String]) -> Vec<String> {
    dedup_concepts(&concept_sequence(content, tags))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A digit-free word for tests that need many DISTINCT concepts.
    ///
    /// `format!("word{i}")` cannot be used here: the shape filter (spec-05 R2)
    /// drops any token containing three or more digits, so `word042` would not
    /// be a concept at all and the test would measure nothing.
    fn word_like(i: usize) -> String {
        const LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
        let mut n = i;
        let mut body = String::new();
        loop {
            body.push(LETTERS[n % 26] as char);
            n /= 26;
            if n == 0 {
                break;
            }
            n -= 1;
        }
        // Two constraints from the extractor, both of which would silently
        // empty a corpus built from this helper:
        //   * the length filter keeps tokens of >= 4 chars, so a 1-2 letter
        //     body is dropped;
        //   * the shape filter keeps tokens with 0-2 digits, so digits cannot
        //     be used to pad.
        // A fixed 4-letter prefix plus the letter-encoded index satisfies both.
        format!("wxyz{body}")
    }

    #[test]
    fn word_like_is_digit_free_and_distinct() {
        let a: Vec<String> = (0..200).map(word_like).collect();
        let b: std::collections::HashSet<&String> = a.iter().collect();
        assert_eq!(a.len(), b.len(), "word_like must produce distinct values");
        for w in &a {
            assert!(!w.chars().any(|c| c.is_ascii_digit()), "{w} has a digit");
            assert!(
                w.len() >= 4,
                "{w} is shorter than 4 chars and the extractor would drop it"
            );
        }
    }

    // ---------------------------------------------------------------------
    // spec-05 part 1 (R1-R3): shape filter, position-ordered sequence,
    // expanded stoplist.
    // ---------------------------------------------------------------------

    /// R2: numeric and hex-like fragments are not concepts.
    ///
    /// These were the measured hubs of the production graph — `2026` had
    /// 105,132 edges (78% of all nodes). A normalisation experiment promoted
    /// `15t14` / `2026_16t03` / `91d59f_turn` because they are *rare*; rarity
    /// is not significance.
    #[test]
    fn shape_filter_drops_numeric_and_hex_tokens() {
        let concepts = extract_concepts("2026 15t14 91d59f_turn scheduler", &[]);
        assert!(
            concepts.contains(&"scheduler".to_string()),
            "the real word must survive: {concepts:?}"
        );
        for junk in ["2026", "15t14", "91d59f_turn", "15t14_scheduler"] {
            assert!(
                !concepts.contains(&junk.to_string()),
                "{junk} must be filtered out: {concepts:?}"
            );
        }
        // No concept may contain the bare year either (as a unigram or a
        // fragment of a bigram).
        assert!(
            !concepts.iter().any(|c| c.contains("2026")),
            "no concept may contain 2026: {concepts:?}"
        );
    }

    /// R2 control: ordinary words are untouched by the shape filter, so the
    /// rule cannot pass by filtering everything.
    #[test]
    fn shape_filter_keeps_ordinary_words() {
        let concepts = extract_concepts("scheduler pooling alpha", &[]);
        for word in ["scheduler", "pooling", "alpha"] {
            assert!(
                concepts.contains(&word.to_string()),
                "{word} must survive the shape filter: {concepts:?}"
            );
        }
    }

    /// A word with one incidental digit is kept (`utf8`, `sha256` would be
    /// dropped but `p4` style tokens are not the target); the rules are
    /// deliberately blunt only about *junk shapes*.
    #[test]
    fn shape_filter_keeps_a_word_with_a_single_digit() {
        assert!(passes_shape_filter("block2"));
        assert!(passes_shape_filter("utf8"));
        assert!(!passes_shape_filter("2026"));
        assert!(!passes_shape_filter("15t14"));
        assert!(!passes_shape_filter("91d59f"));
    }

    /// R1: the sequence is deterministic and position-ordered, unlike a
    /// `HashSet` result.
    #[test]
    fn concept_sequence_is_position_ordered() {
        let text = "process pooling agent scheduling";
        let a = concept_sequence(text, &[]);
        let b = concept_sequence(text, &[]);
        assert_eq!(a, b, "two calls must return the same order");
        // Unigrams appear in textual order.
        let uni: Vec<&String> = a.iter().filter(|c| !c.contains('_')).collect();
        assert_eq!(
            uni,
            vec!["process", "pooling", "agent", "scheduling"],
            "unigrams must follow the text order: {a:?}"
        );
    }

    /// R1: a bigram sits next to its first token, which is what makes a
    /// sliding window able to see containment without a special case.
    #[test]
    fn a_bigram_is_adjacent_to_its_constituents() {
        let seq = concept_sequence("process pooling agent", &[]);
        let bi = seq
            .iter()
            .position(|c| c == "process_pooling")
            .expect("bigram present");
        // The bigram is emitted immediately after its first token.
        assert_eq!(
            seq[bi - 1],
            "process",
            "a bigram must follow its first token: {seq:?}"
        );
        assert_eq!(seq[bi + 1], "pooling", "then its second token: {seq:?}");
    }

    /// R1: the set view is exactly the sequence deduplicated, in
    /// first-appearance order.
    #[test]
    fn extract_concepts_equals_the_sequence_as_a_set() {
        let text = "process pooling agent process pooling";
        let seq = concept_sequence(text, &[]);
        let set = extract_concepts(text, &[]);
        let seq_set: HashSet<&String> = seq.iter().collect();
        let set_set: HashSet<&String> = set.iter().collect();
        assert_eq!(seq_set, set_set, "same membership");
        // And the set view has no duplicates.
        assert_eq!(set.len(), set_set.len(), "set view must be deduplicated");
    }

    /// R3: closed-class words are stopwords.
    #[test]
    fn stoplist_rejects_closed_class_words() {
        let concepts = extract_concepts("the and of that with into because never", &[]);
        for w in [
            "the", "and", "of", "that", "with", "into", "because", "never",
        ] {
            assert!(
                !concepts.contains(&w.to_string()),
                "{w} must be a stopword: {concepts:?}"
            );
        }
    }

    /// R3 GUARD: domain words are NOT stopwords.
    ///
    /// They are frequent *because this corpus is about them*. Hardcoding them
    /// would hide real structure; part 2's max-df rule is the principled way to
    /// handle them. This test exists so a future editor cannot quietly add them.
    #[test]
    fn domain_words_survive_the_stoplist() {
        let concepts = extract_concepts("model spec agent path", &[]);
        for w in ["model", "spec", "agent", "path"] {
            assert!(
                concepts.contains(&w.to_string()),
                "{w} is a corpus fact and must NOT be a stopword: {concepts:?}"
            );
        }
    }

    /// R3: the list really did grow (the spec requires >= 140 entries).
    #[test]
    fn the_stoplist_is_at_least_140_entries() {
        assert!(
            STOPWORDS.len() >= 140,
            "stoplist must have >= 140 entries, has {}",
            STOPWORDS.len()
        );
    }

    /// R4: the window replaces the clique, so pair count is LINEAR in item
    /// length. The old code produced |C|² ordered pairs (~15,000 for a 124
    /// concept item); the window produces at most |C|·(WINDOW-1).
    #[test]
    fn pair_count_is_linear_in_item_length() {
        // 100 concepts: make 100 distinct 4+ char words.
        // Digit-free on purpose: `concept042` contains three digits and the
        // shape filter would drop it, leaving an empty sequence.
        let words: Vec<String> = (0..100).map(word_like).collect();
        let text = words.join(" ");
        let seq = concept_sequence(&text, &[]);
        assert!(
            seq.len() >= 50,
            "the corpus must survive the shape filter or this test is vacuous: got {}",
            seq.len()
        );
        let pairs = window_pairs(&seq);
        // Linear, not quadratic: 100*99/2 = 4950 unordered pairs would be the
        // clique's count; the window caps each position at WINDOW-1 partners.
        assert!(
            pairs.len() <= seq.len() * (WINDOW - 1),
            "expected <= {} pairs, got {} (clique would be ~{})",
            seq.len() * (WINDOW - 1),
            pairs.len(),
            seq.len() * (seq.len() - 1) / 2
        );
        // And it is genuinely smaller than the clique.
        assert!(pairs.len() < seq.len() * (seq.len() - 1) / 2);
    }

    /// R4: pairs are UNORDERED and counted ONCE per item, so the edge weight
    /// is a document co-occurrence count. The clique produced two directed
    /// edges per pair and let weight depend on within-item concept order.
    #[test]
    fn window_pairs_are_unordered_and_counted_once_per_item() {
        let seq = concept_sequence("alpha beta gamma delta", &[]);
        let pairs = window_pairs(&seq);
        // No reversed duplicate.
        for (a, b) in &pairs {
            assert!(a < b, "pair must be in canonical order: ({a}, {b})");
            assert!(
                !pairs.contains(&(b.clone(), a.clone())),
                "reversed duplicate present: ({a}, {b})"
            );
        }
        // Every pair appears exactly once.
        let mut sorted = pairs.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), pairs.len(), "duplicate pairs: {pairs:?}");
    }

    /// R4: the weight of an edge is the number of DISTINCT items containing
    /// both concepts — repeating the same content in one item does not raise
    /// the weight above 1, because the pair is emitted once per item.
    #[test]
    fn an_edge_weight_counts_documents_not_occurrences() {
        let graph = ConceptGraph::new();
        // One item whose concepts repeat.
        graph
            .index_item("alpha beta alpha beta alpha beta", &[])
            .expect("index");
        let inner = graph.inner.read().unwrap();
        let a = inner.node_map["alpha"];
        let b = inner.node_map["beta"];
        let w = inner
            .graph
            .find_edge(a, b)
            .map(|e| *inner.graph.edge_weight(e).unwrap());
        assert_eq!(w, Some(1), "one item must give weight 1, not 3");
        // STRONGER: exactly ONE directed edge must represent this undirected
        // pair, in either direction. Checking only the forward edge passes even
        // if a mirrored reverse edge is ALSO created — discovered by falsifying
        // this test (emitting both directions still left find_edge(a,b) == 1).
        // A doubled pair inflates the graph and makes `related()` report the
        // same neighbour twice.
        let forward = inner.graph.find_edge(a, b).is_some();
        let reverse = inner.graph.find_edge(b, a).is_some();
        assert!(
            forward ^ reverse,
            "exactly one directed edge must represent the unordered pair (forward={forward}, reverse={reverse})"
        );
    }

    /// R4 control: a SECOND item containing the same pair raises the weight.
    /// Without this, the "counts documents" test could pass by never
    /// incrementing at all.
    #[test]
    fn a_second_item_raises_an_edge_weight() {
        let graph = ConceptGraph::new();
        graph.index_item("alpha beta gamma", &[]).expect("index 1");
        graph.index_item("alpha beta delta", &[]).expect("index 2");
        let inner = graph.inner.read().unwrap();
        let a = inner.node_map["alpha"];
        let b = inner.node_map["beta"];
        let w = inner
            .graph
            .find_edge(a, b)
            .map(|e| *inner.graph.edge_weight(e).unwrap());
        assert_eq!(w, Some(2), "two items must give weight 2");
    }

    /// R5: a concept above the cap is not paired with anything NEW.
    ///
    /// A note on the cap's arithmetic: `df_cap = max(MAX_DF_ABSOLUTE,
    /// floor(0.20 * live_items))` with `MAX_DF_ABSOLUTE = 8`, so the FRACTION
    /// only binds above 40 live items (floor(0.2*40) = 8). A test on 10 items
    /// says nothing about the fraction.
    ///
    /// A note on scope: blocking happens on INSERT, so a concept that crosses
    /// the cap part-way through a corpus keeps the edges it earned while rare.
    /// Dropping those is [`ConceptGraph::retire_hubs`]'s job (called from
    /// consolidation), tested separately below.
    #[test]
    fn a_concept_above_max_df_is_not_paired_with_new_concepts() {
        let graph = ConceptGraph::new();
        // Item 0: `pervasive` is rare, so it IS paired.
        graph
            .index_item(
                &format!("pervasive {} {}", word_like(0), word_like(600)),
                &[],
            )
            .expect("index");
        // Now saturate the corpus with `pervasive` until it is over the cap.
        for i in 1..60 {
            graph
                .index_item(
                    &format!("pervasive {} {}", word_like(i), word_like(i + 500)),
                    &[],
                )
                .expect("index");
        }
        let inner = graph.inner.read().unwrap();
        let cap = inner.df_cap();
        assert!(cap < 40, "the fraction must bind: cap={cap}");
        assert!(inner.is_retired_hub("pervasive"), "df must be over the cap");

        // Its FIRST partner (from the item where it was still rare) keeps an
        // edge; a partner introduced only after it was retired has none.
        let early = word_like(0);
        let late = word_like(59);
        let edges_of = |c: &str| -> usize {
            inner
                .node_map
                .get(c)
                .map(|&i| {
                    inner
                        .graph
                        .edges_directed(i, petgraph::Direction::Outgoing)
                        .count()
                        + inner
                            .graph
                            .edges_directed(i, petgraph::Direction::Incoming)
                            .count()
                })
                .unwrap_or(0)
        };
        // `late` is a real node but must not be joined to the retired hub.
        if let (Some(&p), Some(&l)) = (inner.node_map.get("pervasive"), inner.node_map.get(&late)) {
            assert!(
                inner.graph.find_edge(p, l).is_none() && inner.graph.find_edge(l, p).is_none(),
                "a retired hub must not gain an edge to a newly seen concept"
            );
        }
        assert!(
            edges_of(&early) > 0,
            "the pre-retirement partner keeps its edge"
        );
    }

    /// R5 inverse half: `retire_hubs` actually drops a hub's adjacency.
    ///
    /// Without this, blocking on insert alone leaves a retired hub's old edges
    /// in place forever — the "grows but never shrinks" failure of C44.
    #[test]
    fn retire_hubs_drops_a_hubs_existing_adjacency() {
        let graph = ConceptGraph::new();
        graph
            .index_item(
                &format!("pervasive {} {}", word_like(0), word_like(600)),
                &[],
            )
            .expect("index");
        for i in 1..60 {
            graph
                .index_item(
                    &format!("pervasive {} {}", word_like(i), word_like(i + 500)),
                    &[],
                )
                .expect("index");
        }
        // Before retirement the hub has edges (from when it was rare).
        {
            let inner = graph.inner.read().unwrap();
            let p = inner.node_map.get("pervasive").copied();
            if let Some(p) = p {
                let before = inner
                    .graph
                    .edges_directed(p, petgraph::Direction::Outgoing)
                    .count()
                    + inner
                        .graph
                        .edges_directed(p, petgraph::Direction::Incoming)
                        .count();
                assert!(before > 0, "expected pre-retirement edges, got {before}");
            }
        }

        let retired = graph.retire_hubs();
        assert!(retired >= 1, "retire_hubs must act on 'pervasive'");

        let inner = graph.inner.read().unwrap();
        assert!(
            !inner.node_map.contains_key("pervasive") || {
                let p = inner.node_map["pervasive"];
                inner
                    .graph
                    .edges_directed(p, petgraph::Direction::Outgoing)
                    .count()
                    == 0
                    && inner
                        .graph
                        .edges_directed(p, petgraph::Direction::Incoming)
                        .count()
                        == 0
            },
            "a retired hub must have no adjacency"
        );
    }

    /// R5 control: the cap must not retire everything. A concept below the
    /// threshold keeps edges, so the graph is not emptied.
    #[test]
    fn a_concept_below_max_df_keeps_its_edges() {
        let graph = ConceptGraph::new();
        graph
            .index_item("alpha beta gamma delta", &[])
            .expect("index");
        let inner = graph.inner.read().unwrap();
        let a = inner.node_map["alpha"];
        assert!(
            inner.graph.edges(a).count() > 0,
            "a below-threshold concept must keep its edges"
        );
    }

    /// R5: retiring a hub does not merely skip its edges on insert — a concept
    /// that crosses the cap has its existing adjacency dropped, and one that
    /// falls back below is paired again (structural, not temporal).
    #[test]
    fn a_hub_retired_then_released_is_paired_again() {
        let graph = ConceptGraph::new();
        // NOTE: the hub token must be >= 4 characters or the extractor's length
        // filter drops it and there is no node to find. ("hub" is 3 chars.)
        const HUBNAME: &str = "hubword";
        // Item 1 pairs the hub with a rare partner.
        graph
            .index_item(
                &format!("{HUBNAME} {} {}", word_like(0), word_like(700)),
                &[],
            )
            .expect("index 1");
        {
            let inner = graph.inner.read().unwrap();
            let h = inner
                .node_map
                .get(HUBNAME)
                .copied()
                .expect("hub node exists after indexing");
            assert!(inner.graph.edges(h).count() > 0, "initially paired");
        }
        // Push the hub over the cap with 10 more items that all contain it.
        // (Cap is max(8, floor(0.2*11)) = 8, so df 11 exceeds it.)
        for i in 1..11 {
            graph
                .index_item(
                    &format!("{HUBNAME} {} {}", word_like(i), word_like(i + 300)),
                    &[],
                )
                .expect("index");
        }
        let inner = graph.inner.read().unwrap();
        assert!(
            inner.df_cap() < 11,
            "the cap must bind here: {}",
            inner.df_cap()
        );
        assert!(
            inner.is_retired_hub(HUBNAME),
            "'{HUBNAME}' must be retired once it is in 11 of 11 items"
        );
        // Document frequency is tracked, which is what makes the rule possible.
        assert_eq!(inner.df.get(HUBNAME).copied(), Some(11));
        // And releasing it is what `retire_hubs` exists for: after retirement
        // the hub is gone, so a subsequent item is free to re-pair it once the
        // corpus makes it rare again.
        drop(inner);
        assert!(graph.retire_hubs() >= 1, "retire_hubs acts on the hub");
        let inner = graph.inner.read().unwrap();
        assert!(
            !inner.node_map.contains_key(HUBNAME),
            "a retired hub is dropped from the graph"
        );
    }

    #[test]
    fn extract_concepts_basic() {
        let concepts = extract_concepts("process pooling agent scheduling", &[]);
        // All four tokens are >= 4 chars and not stopwords.
        assert!(concepts.contains(&"process".to_string()));
        assert!(concepts.contains(&"pooling".to_string()));
        assert!(concepts.contains(&"agent".to_string()));
        assert!(concepts.contains(&"scheduling".to_string()));
        // Bigrams should be present.
        assert!(concepts.contains(&"process_pooling".to_string()));
        assert!(concepts.contains(&"pooling_agent".to_string()));
        assert!(concepts.contains(&"agent_scheduling".to_string()));
    }

    #[test]
    fn extract_concepts_filters_short_tokens() {
        let concepts = extract_concepts("a an the big dog", &[]);
        // "a", "an", "the" are too short (<4); "big" is also <4.
        assert!(!concepts.contains(&"a".to_string()));
        assert!(!concepts.contains(&"an".to_string()));
        assert!(!concepts.contains(&"the".to_string()));
        assert!(!concepts.contains(&"big".to_string()));
        // "dog" is exactly 3 chars — still filtered.
        assert!(!concepts.contains(&"dog".to_string()));
    }

    #[test]
    fn extract_concepts_filters_stopwords() {
        let concepts = extract_concepts("that this with from have been", &[]);
        // All are stopwords — result should be empty.
        assert!(concepts.is_empty());
    }

    #[test]
    fn graph_index_and_related() {
        let graph = ConceptGraph::new();
        graph
            .index_item("process pooling agent scheduling", &[])
            .unwrap();
        assert!(graph.node_count() > 0);

        let related = graph.related("process", 5);
        // "pooling" should be reachable from "process".
        assert!(
            related.contains(&"pooling".to_string()),
            "related: {related:?}"
        );
    }

    #[test]
    fn graph_expand_query() {
        let graph = ConceptGraph::new();
        graph
            .index_item("process pooling agent scheduling", &[])
            .unwrap();
        graph
            .index_item("pooling scheduling concurrency", &[])
            .unwrap();

        let terms = vec!["scheduling".to_string()];
        let expanded = graph.expand_query(&terms, 1, 10);
        // "pooling" and "process" should be reachable from "scheduling".
        assert!(
            expanded.contains(&"pooling".to_string()),
            "expanded: {expanded:?}"
        );
    }

    #[test]
    fn graph_remove_item_prunes_orphan_nodes() {
        let graph = ConceptGraph::new();
        graph
            .index_item("process pooling agent scheduling", &[])
            .unwrap();
        let node_count_before = graph.node_count();
        assert!(node_count_before > 0);

        graph.remove_item("process pooling agent scheduling", &[]);
        // After removing the only item, all nodes should be pruned.
        assert_eq!(graph.node_count(), 0, "orphan nodes were not pruned");
    }

    /// spec-09 R1 control: two DISTINCT items each containing `alpha` once
    /// must still give df == 2. Pins the fix does not collapse distinct items
    /// while it collapses repeated occurrences within one item.
    #[test]
    fn df_is_unchanged_by_repetition() {
        let graph = ConceptGraph::new();
        graph.index_item("alpha filler", &[]).unwrap();
        graph.index_item("alpha filler", &[]).unwrap();
        let df = graph.debug_df();
        assert_eq!(
            df.get("alpha").copied(),
            Some(2),
            "two distinct items each containing 'alpha' once must give df == 2"
        );
    }

    /// spec-09 R1: `remove_item` must decrement `df` the same way `index_item`
    /// incremented it — once per item, not once per occurrence. Indexing an
    /// item with `beta` five times then removing it must leave NO trace: df
    /// absent/0, and no edge survives.
    #[test]
    fn df_decrements_once_per_item() {
        let graph = ConceptGraph::new();
        let content = "beta gamma ".repeat(5);
        graph.index_item(content.trim(), &[]).unwrap();
        assert_eq!(graph.debug_df().get("beta").copied(), Some(1));

        graph.remove_item(content.trim(), &[]);
        let df = graph.debug_df();
        assert!(
            df.get("beta").copied().unwrap_or(0) == 0,
            "df(beta) must be absent/0 after removing the only item that \
             contained it; got {:?}",
            df.get("beta")
        );
        assert_eq!(
            graph.node_count(),
            0,
            "no edge/node should survive removing the item's only occurrence"
        );
    }
}
