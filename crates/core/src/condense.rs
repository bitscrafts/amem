//! spec-08 (register C75 + S5 brief): condense-before-evict. This is the
//! **only** mechanism in the crate that may lead to a permanent (hard)
//! delete — see `AgentMemory::run_eviction` in `memory.rs`, which is the
//! only caller of the store/fulltext primitives this module's types feed.
//!
//! **Pure module**: no store, no fulltext, no async, no I/O. Every function
//! here is a plain data transformation or a plain predicate; the runner that
//! reads the corpus, writes through `store_insight`, and deletes lives in
//! `memory.rs` (`AgentMemory::run_eviction`) — see that method's doc comment
//! for why the write path and the delete-order matter (the same G6 shape as
//! spec-07's synthesis: a condensation written any other way is unreachable
//! from `retrieve_semantic`).
//!
//! A condensation is an ordinary [`crate::types::MemoryItem`] distinguished
//! only by its key shape and tags (see [`condensed_key`] /
//! [`condensation_source`]) — never a new table, never a new field on any
//! bincode-stored type (G4).

include!("condense_parts/part01.rs");
include!("condense_parts/part02.rs");
