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
}
