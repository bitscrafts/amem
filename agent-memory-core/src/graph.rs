//! [`ConceptGraph`]: keyword co-occurrence graph for GraphRAG-style query
//! expansion, backing [`crate::memory::AgentMemory::retrieve_related`].
//!
//! ## Prior art
//!
//! The lexical concept-extraction algorithm and co-occurrence graph
//! structure are inspired by a read-only reference copy kept at
//! `../../docs/agent-memory/prior-art/orki-concept_graph.rs.reference`
//! (relative to this crate's root, `agent-memory-core/`). Per this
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
//! 2. Remove a small embedded English stopword list.
//! 3. Keep tokens with length >= 4.
//! 4. Slide a 2-token window over the remaining sequence to also produce
//!    bigrams (joined as `"word1_word2"`).
//! 5. Return the deduplicated union of unigrams and bigrams.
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

#![allow(dead_code, clippy::result_large_err)]

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write as IoWrite;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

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
}

/// Mutable inner state: the graph itself plus a concept-string -> node-index
/// map for O(1) lookups on insert/query.
struct GraphInner {
    graph: DiGraph<String, u32>,
    node_map: HashMap<String, NodeIndex>,
}

impl ConceptGraph {
    /// Construct an empty graph.
    pub fn new() -> Self {
        Self {
            inner: RwLock::new(GraphInner {
                graph: DiGraph::new(),
                node_map: HashMap::new(),
            }),
            save_path: PathBuf::new(),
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
                }),
                save_path,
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
            inner: RwLock::new(GraphInner { graph, node_map }),
            save_path,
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
        file.flush()
            .map_err(|source| crate::error::Error::Io {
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

    /// Extract concepts from `content`/`tags` (see [`extract_concepts`])
    /// and increment co-occurrence edge weights between every pair.
    pub fn index_item(&self, content: &str, tags: &[String]) -> Result<()> {
        let concepts = extract_concepts(content, tags);
        if concepts.len() < 2 {
            return Ok(());
        }

        let mut inner = self.inner.write().unwrap();

        // Ensure all concept nodes exist, collecting their NodeIndex values.
        let indices: Vec<NodeIndex> = concepts
            .iter()
            .map(|concept| {
                if let Some(&idx) = inner.node_map.get(concept) {
                    idx
                } else {
                    let idx = inner.graph.add_node(concept.clone());
                    inner.node_map.insert(concept.clone(), idx);
                    idx
                }
            })
            .collect();

        // Increment edge weights for every ordered pair (a, b) where a != b.
        for i in 0..indices.len() {
            for j in 0..indices.len() {
                if i == j {
                    continue;
                }
                let src = indices[i];
                let tgt = indices[j];
                if let Some(edge_idx) = inner.graph.find_edge(src, tgt) {
                    *inner.graph.edge_weight_mut(edge_idx).unwrap() += 1;
                } else {
                    inner.graph.add_edge(src, tgt, 1u32);
                }
            }
        }

        Ok(())
    }

    /// Inverse of [`index_item`][Self::index_item]: decrement co-occurrence
    /// edge weights for `content`/`tags`'s concept pairs, dropping edges
    /// that reach weight 0 and pruning any resulting orphan nodes.
    pub fn remove_item(&self, content: &str, tags: &[String]) {
        let concepts = extract_concepts(content, tags);
        if concepts.len() < 2 {
            return;
        }

        let mut inner = self.inner.write().unwrap();

        // Collect NodeIndex values for concepts that exist in the graph.
        let indices: Vec<Option<NodeIndex>> = concepts
            .iter()
            .map(|concept| inner.node_map.get(concept).copied())
            .collect();

        // Decrement edge weights for every ordered pair. We must not collect
        // edge indices to remove later, because petgraph swaps the last edge
        // into a removed slot (invalidating other indices in the vec).
        // Instead: decrement first in one pass (marking zero-weight edges),
        // then remove in a second pass using find_edge (which is stable).
        for i in 0..indices.len() {
            for j in 0..indices.len() {
                if i == j {
                    continue;
                }
                let (Some(src), Some(tgt)) = (indices[i], indices[j]) else {
                    continue;
                };
                if let Some(edge_idx) = inner.graph.find_edge(src, tgt) {
                    let w = inner.graph.edge_weight_mut(edge_idx).unwrap();
                    if *w > 0 {
                        *w -= 1;
                    }
                }
            }
        }

        // Remove zero-weight edges. Collect (src, tgt) pairs whose weight
        // dropped to zero, then remove them one at a time via find_edge so
        // we always look up a fresh, valid EdgeIndex after each removal.
        let zero_pairs: Vec<(NodeIndex, NodeIndex)> = indices
            .iter()
            .enumerate()
            .flat_map(|(i, &src_opt)| {
                indices.iter().enumerate().filter_map(move |(j, &tgt_opt)| {
                    if i == j {
                        return None;
                    }
                    let (src, tgt) = (src_opt?, tgt_opt?);
                    Some((src, tgt))
                })
            })
            .collect();

        for (src, tgt) in zero_pairs {
            if let Some(edge_idx) = inner
                .graph
                .find_edge(src, tgt)
                .filter(|&e| *inner.graph.edge_weight(e).unwrap() == 0)
            {
                inner.graph.remove_edge(edge_idx);
            }
        }

        // Prune orphan nodes (no incoming or outgoing edges).
        // We must look up each NodeIndex fresh from node_map each time because
        // petgraph's remove_node swaps the last node into the removed slot,
        // invalidating previously-stored NodeIndex values for the swapped node.
        let orphan_concepts: Vec<String> = concepts
            .iter()
            .filter(|concept| {
                if let Some(&idx) = inner.node_map.get(*concept) {
                    let has_outgoing = inner.graph.edges(idx).next().is_some();
                    let has_incoming = inner
                        .graph
                        .edges_directed(idx, petgraph::Direction::Incoming)
                        .next()
                        .is_some();
                    !has_outgoing && !has_incoming
                } else {
                    false
                }
            })
            .cloned()
            .collect();

        for concept in orphan_concepts {
            // Re-fetch the NodeIndex each time — remove_node may have swapped it.
            if let Some(idx) = inner.node_map.remove(&concept) {
                inner.graph.remove_node(idx);
                // petgraph swaps the last node into `idx`'s slot. We must update
                // node_map to reflect the new location of that swapped-in node.
                // The swapped-in node now lives at index `idx` and its label is
                // accessible via inner.graph[idx] — if idx is still valid.
                if inner.graph.node_count() > 0 {
                    // Check if idx is still a valid node index (it will be if the
                    // swapped node is now there).
                    if inner.graph.node_weight(idx).is_some() {
                        let swapped_label = inner.graph[idx].clone();
                        // Update node_map: the swapped node's entry still points
                        // to its old NodeIndex (which is now invalid). Re-point it.
                        inner.node_map.insert(swapped_label, idx);
                    }
                }
            }
        }
    }

    /// Return up to `limit` concepts most strongly co-occurring with
    /// `concept` (1-hop neighbours, sorted by descending edge weight).
    /// Returns an empty vec if `concept` is not present in the graph.
    pub fn related(&self, concept: &str, limit: usize) -> Vec<String> {
        let inner = self.inner.read().unwrap();

        let Some(&node_idx) = inner.node_map.get(concept) else {
            return vec![];
        };

        let mut neighbours: Vec<(String, u32)> = inner
            .graph
            .edges(node_idx)
            .map(|edge| {
                let target_idx = edge.target();
                let weight = *edge.weight();
                let label = inner.graph[target_idx].clone();
                (label, weight)
            })
            .collect();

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
                    // Look up the actual edge weight for the scoring.
                    let weight = {
                        let inner = self.inner.read().unwrap();
                        inner
                            .node_map
                            .get(concept)
                            .and_then(|&src| inner.node_map.get(&neighbour).map(|&tgt| (src, tgt)))
                            .and_then(|(src, tgt)| inner.graph.find_edge(src, tgt))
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

    /// Number of directed edges currently in the graph.
    pub fn edge_count(&self) -> usize {
        self.inner.read().unwrap().graph.edge_count()
    }
}

impl Default for ConceptGraph {
    fn default() -> Self {
        Self::new()
    }
}

/// Embedded English stopword list (~50 common words, all lowercase, length >= 4
/// so they overlap with the length filter applied after tokenization).
static STOPWORDS: &[&str] = &[
    "that", "this", "with", "from", "have", "been", "will", "what", "when",
    "where", "which", "they", "their", "them", "then", "than", "also", "into",
    "more", "some", "such", "most", "like", "over", "only", "well", "even",
    "back", "much", "come", "here", "just", "know", "take", "make", "does",
    "your", "very", "still", "each", "both", "same", "other", "through",
    "after", "before", "between", "being", "those", "these", "about", "would",
    "could", "should",
];

/// Extract a deduplicated set of concepts (unigrams union bigrams) from
/// `content` and `tags`, per the algorithm documented on the module-level
/// doc comment.
///
/// Tokenization, stopword filtering (embedded list, ~50 common English
/// words), the length->=4 filter, and bigram construction are all
/// reimplemented here independently — see the module doc comment's "Prior
/// art" note.
pub fn extract_concepts(content: &str, tags: &[String]) -> Vec<String> {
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

    // 3. Build the filtered token sequence (length >= 4, not a stopword).
    let stopword_set: HashSet<&str> = STOPWORDS.iter().copied().collect();
    let filtered: Vec<String> = tokens
        .into_iter()
        .filter(|t| t.len() >= 4 && !stopword_set.contains(t.as_str()))
        .collect();

    // 4. Collect unigrams.
    let mut concepts: HashSet<String> = filtered.iter().cloned().collect();

    // 5. Slide a 2-token window to produce bigrams.
    for window in filtered.windows(2) {
        concepts.insert(format!("{}_{}", window[0], window[1]));
    }

    // 6. Return as a Vec (order is non-deterministic from HashSet, which is
    //    acceptable — callers only care about set membership).
    concepts.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
