//! spec-10 — opus's ordered fixes 1–5, implemented as a PAIRED protocol.
//!
//! This file is appended to `graph_lane.rs`. It adds:
//!
//! * [`df_bucket`] — the bucketed df match the spec asked for (the old code used
//!   exact `==`).
//! * [`PairedReport`] / [`PairedOutcome`] — per-item paired outcomes, so McNemar
//!   is computable and the two arms cannot be compared over different items.
//! * [`masked_seed_recovery_paired`] — fixes 1, 2 and 3: ONE population, ONE graph
//!   state, the SAME seed for both arms, the null differing only in its EXPANSION,
//!   and the anchor-in-expansion share reported.
//! * [`sibling_seed_recovery`] — fix 4: relevance from OUTSIDE the graph
//!   (`eval::key_family` siblings), no adjacency required.
//! * [`fused_harm_arm`] — fix 5: the fused comparison G2 actually needs.
//!
//! ## Why the paired protocol exists (opus's re-review, measured)
//!
//! The first masked implementation reported Null `seeds_with_df1 = 92` against Raw
//! `57`, which is impossible: Null's seed was drawn with the SAME df as Raw's
//! anchor and Null's population was a subset. Two causes:
//!
//! 1. `remove_item` + `index_item` is **not** a faithful round trip over a sweep
//!    (`graph_roundtrip`: fresh `edges=1266039` vs swept `edges=1279440`).
//! 2. The Null arm `continue`d BEFORE the round trip when it had no candidate, so
//!    the two arms held **different graphs** at the same index.
//!
//! The paired protocol removes (2) structurally — one round trip per item, taken
//! before any arm-specific branch, and an item that cannot be measured in EITHER
//! arm is skipped for both. For (1) it offers [`SweepMode`]: `Incremental` (fast,
//! drifts) or `ExactRebuild` (a fresh graph per item, which cannot drift). The
//! measurement uses `ExactRebuild`; the cost is reported rather than assumed.

include!("graph_lane_paired_parts/part01.rs");
include!("graph_lane_paired_parts/part02.rs");
include!("graph_lane_paired_parts/part03.rs");
