//! The entity graph: a typed knowledge graph derived from items.
//!
//! This is the SECOND graph in amem, and it is deliberately separate from the
//! lexical co-occurrence graph in `graph.rs` / `graph_lane.rs`:
//!
//! ```text
//!                      lexical graph          entity graph (this module)
//!   node               token                  typed entity
//!   edge               "within 6 tokens"      typed, weighted relation
//!   provenance         a count                an LLM description in words
//!   how it is built    a tokenizer            an LLM reading the text
//!   knows              which words co-occur   what things ARE and how they relate
//! ```
//!
//! The lexical graph was measured against three pre-registered gates (G1 local
//! recovery 2.19%/2.38% vs a null control; G2 harm 29 gained / 286 lost = 0.10;
//! G3 thematic 2.79 points against a >=10 bar) and failed all three — it
//! degrades retrieval, because a co-occurrence edge is a lossy copy of the
//! signal BM25 already indexes. Those measurements describe THAT artifact; they
//! say nothing about this one, which is why it is built separately rather than
//! as a replacement for anything.
//!
//! Both can coexist: separate tables, separate flags, no shared state, and
//! neither is a fallback for the other. They answer different questions.
//!
//! ## What this module owns
//!
//! - The record types persisted in the `ENTITY` / `RELATION` tables.
//! - The normalisation rule that merges mentions of the same entity into one
//!   node, and the merge rule for descriptions and strengths.
//! - Aggregation of the relation multigraph into `degree`, so the reader can
//!   rank without recomputing adjacency.
//!
//! It does NOT own extraction (that is `examples/entity_extract_corpus.rs`,
//! which writes the JSONL cache) nor retrieval (the reader consumes this).
//!
//! Nothing here is wired into a query path. Importing the module changes no
//! behaviour.

include!("entity_graph_parts/part01.rs");
include!("entity_graph_parts/part02.rs");
