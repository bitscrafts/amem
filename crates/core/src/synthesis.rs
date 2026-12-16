//! Memory synthesis (spec-07, register C39 stage 6): deterministic cluster
//! selection over live items, code-validated write-time checks, and the
//! [`ClusterSynthesiser`] seam an LLM (or a test mock) fills in.
//!
//! **What this module is not**: it never talks to the store, the embedder,
//! or an LLM directly. Code here picks clusters and validates drafts; the
//! runner that reads the corpus, calls a [`ClusterSynthesiser`], and writes
//! through `AgentMemory::store_insight` lives in `memory.rs`
//! (`AgentMemory::run_synthesis`) — see that method's doc comment for why
//! the write path matters (G6: the raw record-write path used elsewhere in
//! `consolidate.rs` would make a synthesis unreachable — no embedding, no
//! fulltext, no graph entry).
//!
//! ## The depth rule (R3)
//!
//! A synthesis of depth `d` (`1 <= d <= MAX_SYNTHESIS_DEPTH`) cites **only**
//! items of depth exactly `d - 1`. Levels never mix. Enforced twice: once at
//! cluster selection ([`select_clusters`], eligibility filter) and once at
//! write-time validation ([`validate_draft`]), so a selection bug can never
//! reach the store.

#[cfg(test)]
mod tests;
include!("synthesis_parts/part01.rs");
include!("synthesis_parts/part02.rs");
