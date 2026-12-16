//! The graded-answer eval's (G5) pure harness: material construction and gate
//! arithmetic, shared by `examples/entity_grade.rs`'s FULL run, `--dump-inputs`
//! and `--ingest-scores` modes so all three agree by construction rather than
//! by three independent (and driftable) implementations.
//!
//! Compiled only with the `entity-graph` feature. Needs no `llm` feature: none
//! of this module calls a model. That is deliberate — spec-13 moved the judge
//! calls behind the Claude Code CLI, but the gate arithmetic and the CLEAN
//! population rule stay in Rust, in one tested place.

include!("grade_gate_parts/part01.rs");
include!("grade_gate_parts/part02.rs");
