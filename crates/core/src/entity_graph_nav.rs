//! Navigation over the entity graph: a node, its neighbourhood, a path between two nodes, and the topics the graph
//! actually holds.
//!
//! WHY THIS EXISTS (2026-12-13, spec-31). The graph could already answer *a query*: `graph-context` returns a subgraph
//! — entities plus their relations — and that is what the `pre_llm_call` hook injects. What it could not do was be
//! **addressed**: name a node, walk from a neighbour you had just discovered, ask for a path, or list the topics that
//! exist. An operator's verdict on that shape was exact: *«que nos serve um grafo que não conseguimos navegar?»*.
//!
//! Everything here is a pure function over `&[EntityRecord]`/`&[RelationRecord]`, so it is testable without a store and
//! reusable from both the REST routes and the CLI. Every traversal is **bounded** and says when a bound was hit: an
//! unbounded walk over a graph that grows with the corpus is an outage waiting for a query.

include!("entity_graph_nav_parts/part01.rs");
include!("entity_graph_nav_parts/part02.rs");
