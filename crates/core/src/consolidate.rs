//! Data lifecycle / consolidation engine: importance-weighted decay,
//! duplicate merging, archive-before-hard-delete eviction, and (optionally)
//! quantizer recalibration. Matches `PLAN.md`'s "Data lifecycle" row:
//! "`consolidate()`: importance / merge / decay / eviction,
//! archive-before-hard-delete — Matches 2026 agent-memory consolidation
//! consensus (SSGM, YantrikDB `think()`)".

include!("consolidate_parts/finalize.rs");
include!("consolidate_parts/merge_lexical.rs");
include!("consolidate_parts/cosine_lane.rs");
include!("consolidate_parts/conflict_detection.rs");
include!("consolidate_parts/report.rs");
include!("consolidate_parts/part01.rs");
include!("consolidate_parts/timing.rs");
include!("consolidate_parts/part02.rs");
include!("consolidate_parts/part03.rs");
include!("consolidate_parts/part04.rs");
include!("consolidate_parts/part05.rs");
include!("consolidate_parts/part06.rs");
