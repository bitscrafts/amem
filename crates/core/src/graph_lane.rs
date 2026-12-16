//! THE GATE FOR C48 — does the concept graph earn a retrieval lane?
//!
//! Register C48 requires proof BEFORE wiring: *"prove it first with
//! leave-one-out lexical recovery (label-free: query with an item's two rarest
//! concepts against a graph built without that item, and measure how often it
//! surfaces when raw BM25 missed it). If the lane does not beat raw BM25
//! decisively, do not ship the lane."*
//!
//! This implements exactly that measurement, in-process, because the question
//! is not expressible over HTTP: it needs a graph built WITHOUT the target item,
//! and the serving graph always contains every live item.
//!
//! ## Why leave-one-out at all
//!
//! An item's rarest concepts co-occur with its other concepts BY CONSTRUCTION —
//! that is how the edges were made. Asking "does expansion from an item's
//! concepts reach that item?" would measure the construction, not the
//! usefulness: the item would be found because its own edges point at it. The
//! only honest question is whether the graph's OTHER items carry enough signal
//! to surface this one.
//!
//! ## The two conditions, and why only the second decides
//!
//! * `raw_bm25_hit` — the item's own rare terms already find it. The lane is not
//!   needed here; counting these would inflate the benefit.
//! * `graph_lane_hit` — expansion terms ALONE (BM25 over the expansion terms,
//!   never appended to the query, never re-embedded) find it **when raw BM25
//!   missed it**. This is the RECOVERY rate, and the register's decision rule is
//!   written against it.
//!
//! ## How leave-one-out is made affordable
//!
//! Rebuilding the graph per item is O(n²) — ~1,100 rebuilds at ~30 s each is
//! hours, and building a fresh tantivy index per query is worse. Instead:
//!
//!   * the fulltext index is built ONCE (the corpus does not change per item);
//!   * the graph is built once, and for each item it is made to be "without that
//!     item" by [`ConceptGraph::remove_item`], measured, then restored with
//!     [`ConceptGraph::index_item`].
//!
//! `remove_item` is the exact inverse of `index_item` (that inverse is what
//! spec-05 wired at all removal paths), and `a_loo_round_trip_restores_the_graph`
//! asserts the round trip is byte-identical, so the subtraction is faithful
//! rather than assumed.
//!
//! ## No embedder, no network, no LLM
//!
//! The proposed lane is deliberately lexical (the old `retrieve_related`
//! appended expansion terms to the query string and re-embedded, dragging the
//! vector toward the corpus centroid — register C48). Measuring the proposed lane
//! needs only tantivy + the graph, both local.

include!("graph_lane_parts/part01.rs");
include!("graph_lane_parts/part02.rs");
