//! spec-24: the graph must participate in RETRIEVAL, not only in injection.
//! spec-26: bounded multi-hop traversal over the same seeds.
//!
//! `entity_reader::context_for_query` already turns a query into matched
//! entities with descriptions — but it never returns an ITEM. Every entity
//! already carries `items: Vec<String>` (the item keys it was extracted
//! from, see `entity_graph::EntityRecord`); this module is the first thing
//! that walks that field to answer a query.
//!
//! ## Why a UNION, not an expansion
//!
//! The lexical co-occurrence lane appended expansion terms to the BM25 query
//! and failed its harm gate: 29 items gained, 286 lost (ratio 0.10, bar >=
//! 2) — see `entity_reader`'s module doc. This module NEVER touches a query.
//! It reuses `context_for_query`'s own entity selection (matching, ranking,
//! capping at `ReaderConfig::max_entities`) and unions the `.items` of
//! whatever entities that already-tested function selected as SEEDS, so this
//! module adds no new matching logic and no new false-positive surface of
//! its own. The union can only ADD candidate items; it structurally cannot
//! perturb or remove anything from a caller's separate base retrieval.
//!
//! ## Multi-hop (spec-26)
//!
//! `graph_lane_items_with` bounds traversal beyond the seeds themselves:
//! hop 1 is exactly the seeds' own `.items` (never capped, so `hops == 1`
//! reproduces `graph_lane_items` byte-for-byte — see [`DEFAULT_HOPS`] and
//! [`LaneConfig`]). Hops 2 and 3 follow `relations`, treated as undirected,
//! bounded by [`LaneConfig::per_entity_fanout`], [`LaneConfig::frontier_cap`]
//! and [`LaneConfig::hub_item_limit`] so the traversal cannot explode across
//! a hub-heavy graph (see spec-26's Verified Premises for the measured
//! shape: two hops reach a p90 of 787 of 1187 corpus items). Every drop is
//! counted in [`LaneStats`], never silent.
//!
//! ## What this does not do
//!
//! Ranking by (seed_count, hop, entity_count, importance, recency) needs a
//! store lookup per candidate item (importance/timestamp live in
//! `Metadata`, not in `EntityRecord`), so this module stops at the pure,
//! store-free part: the traversal, deduplicated, with a provisional
//! deterministic order. The final rank + store-backed tie-break + cap to `k`
//! is `AgentMemory::graph_lane_retrieve[_with]`'s job (`memory.rs`), matching
//! the split `entity_reader::context_for_query` already keeps between "pure
//! ranking over records" and "the store-backed caller".

#[cfg(test)]
mod tests;
include!("graph_retrieval_parts/part01.rs");
include!("graph_retrieval_parts/part02.rs");
