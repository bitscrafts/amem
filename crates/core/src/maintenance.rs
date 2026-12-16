//! NEED-003 (minimal) — the maintenance runner's first job: drain pending KNOWLEDGE items through
//! entity extraction and fold the result into the stored graph incrementally.
//!
//! What the minimal runner consists of (operator decision Q2, 2026-12-16):
//! - a **lease** (`<data_dir>/maintenance.lock`, exclusive create; a stale one older than
//!   `LEASE_TTL_SECS` is taken over) so two runs never race on the same store;
//! - an **idle gate**: the store must not have been written for `idle_secs` (the redb file's mtime is
//!   the last-write stamp) — maintenance runs in the quiet window, not while the service is busy;
//! - **pending KNOWLEDGE items only** (DEF-004: keys under `workspace/activity/` are telemetry and are
//!   never extracted);
//! - a **resumable cache** (`entity-extraction-cache.jsonl`, the format `entity_graph_io` already reads),
//!   so an interrupted drain resumes and a successful item is never paid for twice;
//! - the incremental **merge**: `GraphBuilder::from_graph` seeds the builder with the stored graph and
//!   the new items fold onto it (parity with a full rebuild is tested in `entity_graph.rs`).
//!
//! The extraction call itself is the same one `examples/entity_extract_corpus.rs` used (ollama-cloud
//! chat completions, key from `AGENT_MEMORY_LLM_API_KEY` or `llm-config.json`), moved here so the
//! binary can run it.

include!("maintenance_parts/part01.rs");
include!("maintenance_parts/part02.rs");
