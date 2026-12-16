//! Hybrid retrieval fusion: Reciprocal Rank Fusion (RRF) across multiple
//! ranked result lists (BM25 from [`crate::fulltext::FulltextIndex`],
//! vector similarity from [`crate::vector::VectorBackend`], and
//! graph-expanded vector similarity from [`crate::graph::ConceptGraph`]),
//! plus a temporal decay multiplier applied on top of the fused score.
//!
//! Matches `PLAN.md`'s "Retrieval fusion" row: "Reciprocal Rank Fusion
//! (BM25 + vector + graph-expanded vector) + temporal decay multiplier —
//! Matches GraphRAG hybrid findings (+11% NDCG vs vector-only)".
//!
//! ## Reciprocal Rank Fusion
//!
//! For each ranked list, an item's contribution to the fused score is
//! `1 / (k + rank)`, where `rank` is its 1-indexed position in that list
//! (items absent from a list contribute 0 from it). An item's final RRF
//! score is the sum of its contributions across all lists it appears in.
//! `k` (typically `60.0`, per the original RRF paper — see
//! `docs/agent-memory/references.md`) dampens the influence of any single
//! list's exact rank ordering, especially for high ranks.
//!
//! ## Temporal decay
//!
//! [`temporal_decay_multiplier`] computes an exponential decay factor
//! `0.5 ^ (age_days / half_life_days)` from an item's `timestamp` to "now",
//! intended to be multiplied into a fused RRF score before final ranking
//! (older items rank lower, all else equal) — this is the same half-life
//! model [`crate::consolidate::ConsolidateOptions::half_life_days`] uses
//! for archival decisions, applied here at query time instead of at
//! consolidation time.

#[cfg(test)]
mod tests;
include!("search_parts/part01.rs");
