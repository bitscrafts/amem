//! [`ConceptGraph`]: keyword co-occurrence graph for GraphRAG-style query
//! expansion, backing [`crate::memory::AgentMemory::retrieve_related`].
//!
//! ## Prior art
//!
//! The lexical concept-extraction algorithm and co-occurrence graph
//! structure are inspired by a read-only reference copy kept at
//! `../../docs/agent-memory/prior-art/demo-repo-concept_graph.rs.reference`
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

#[cfg(test)]
mod tests;
include!("graph_parts/part01.rs");
include!("graph_parts/part02.rs");
include!("graph_parts/part03.rs");
include!("graph_parts/part04.rs");
