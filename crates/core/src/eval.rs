//! Memory-quality evaluation — the measurement harness.
//!
//! WHY THIS EXISTS
//! ---------------
//! Every ranking, decay and consolidation decision in this project is a
//! *plausible* choice that has never been measured. The concept graph cost
//! 1.46 GB and 9–12 minutes a night while having **no reader at all**; the
//! retention ladder, the re-scoring pass and the type ladder are all reasoned
//! but unfalsified. The gap is not mechanism, it is *measurement*. Without a
//! harness, a later change that makes retrieval WORSE is indistinguishable from
//! one that makes it better.
//!
//! THE PREMISE THIS REPLACES (and why it was wrong)
//! ------------------------------------------------
//! The planned design was "mine `workspace/activity` for free (query, key-used)
//! pairs". Reconnaissance on 2026-09-22 killed that premise by measurement:
//!
//!   * the only real query log is `$GATE_DIR/<task>.query`, and of 32 files only
//!     **4** are user messages — **28 are internal prompts** (skill-review, cron
//!     prompts) and 28 of 32 are byte-identical duplicates;
//!   * activity records never stored which key a search returned, so there is no
//!     (query, answer) pair to mine in the first place.
//!
//! So the harness must be **label-free**. The signal comes from the corpus
//! itself and from invariants we already believe.
//!
//! TWO MEASURES
//! ------------
//! 1. [`no_loss_probe`] — for each item, build a query from its OWN distinctive
//!    terms and ask whether the item comes back in the top-k. An item that
//!    cannot be found by a query derived from itself is **stored but
//!    unreachable**, which is exactly what `docs/ops/KNOWLEDGE-PRESERVATION.md`
//!    ("knowledge is not lost, ever") claims cannot happen. Until now that rule
//!    was untestable. Measured on the live store 2026-09-22: 90% exact hit,
//!    2% sibling, 8% unreachable — and all three unreachable cases were items
//!    whose distinctive terms are compound identifiers (`bind_addr`,
//!    `orch_request_timeout`), which is a *tokenizer* signal, not a ranking one.
//!
//! 2. [`importance_shuffle_control`] — re-rank the SAME candidate set with
//!    importance shuffled (deterministically) and compare the orderings. This is
//!    opus's control for a specific question: **is the importance multiplier
//!    doing anything?** If shuffled-importance preserves the ranking, then
//!    importance is not influencing retrieval order at all, and effort spent
//!    tuning it is effort spent on nothing.
//!
//! Both are deliberately cheap and deterministic: no LLM, no labels, no network.
//!
//! WHAT THIS IS NOT
//! ----------------
//! It is not a benchmark against external memory datasets (LoCoMo, LongMemEval).
//! Those need labels and a fixed corpus; this must run against the *live* store
//! on every change. It is a **regression detector**, not a leaderboard.

include!("eval_parts/part01.rs");
