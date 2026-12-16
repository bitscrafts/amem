impl ConceptGraph {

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
