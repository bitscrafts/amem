//! [`FulltextIndex`]: `tantivy`-backed BM25 full-text search, one leg of
//! the hybrid retrieval fusion described in `PLAN.md`'s "Retrieval fusion"
//! row (BM25 + vector + graph-expanded vector, combined via
//! [`crate::search::reciprocal_rank_fusion`]).

#![allow(dead_code, unused_mut, clippy::collapsible_if)]
include!("fulltext_parts/part01.rs");
include!("fulltext_parts/part02.rs");
