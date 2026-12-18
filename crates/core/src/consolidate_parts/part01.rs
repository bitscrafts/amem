use std::collections::{HashMap, HashSet};

use chrono::Utc;

use crate::conflict::ConflictDetector;
use crate::error::Result;
use crate::graph::extract_concepts;
use crate::search::temporal_decay_multiplier;
use crate::store::RedbStore;

#[cfg(feature = "llm")]
use crate::types::MergedContent;
use crate::types::{
    ConflictResolutionPlan, LintIssue, LintIssueKind, MemoryItem, MemoryScope, Metadata,
    UsageRecord,
};
use crate::vector::VectorBackend;

/// The review-inbox topic (register C38 / spec-02 R5). Items under this
/// topic are NOT live knowledge — they are withheld conflict plans waiting
/// for a human — so they are excluded when the consolidation corpus
/// snapshot is built, and every hold item is stored under it.
pub const HOLD_TOPIC: &str = "amem-hold";

/// FNV-1a 64-bit, rendered as 16 lowercase hex chars. Used to derive a
/// deterministic key for the withholds inbox: the same pair always maps to
/// the same hold item, so re-runs overwrite rather than duplicate
/// (register C38). No hash crate needed for this.
fn fnv1a_hex(input: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Order-independent key material for a hold pair (spec-02 R4). The plan's
/// `key_a`/`key_b` order comes from `HashMap` iteration, so `("a", "b")` and
/// `("b", "a")` name the SAME pair — but hashing `"{a}\0{b}"` directly
/// produced a DIFFERENT digest for the two orders, so a re-run over the same
/// conflict could write a second hold item instead of overwriting the first,
/// breaking the documented idempotency. Sorting the two keys before joining
/// fixes that with no hash crate (N2); the NUL separator keeps
/// `("ab", "c")` distinct from `("a", "bc")`.
pub fn order_independent_pair_key(a: &str, b: &str) -> String {
    if a <= b {
        format!("{a}\0{b}")
    } else {
        format!("{b}\0{a}")
    }
}

/// Tunable parameters for [`consolidate`], with defaults matching
/// `PLAN.md`'s "Public API" section exactly.
#[derive(Debug, Clone, PartialEq)]
pub struct ConsolidateOptions {
    /// Half-life, in days, used for importance decay (same model as
    /// [`crate::search::temporal_decay_multiplier`], applied here to
    /// decide archive/evict eligibility rather than at query time).
    /// Default `29.5` (roughly one lunar month).
    pub half_life_days: f64,

    /// Decayed-importance floor below which an item becomes eligible for
    /// archival. Default `0.05`.
    pub decay_floor: f64,

    /// Number of days an item remains in `ARCHIVE` (soft-deleted) before
    /// becoming eligible for hard deletion via `AgentMemory::run_eviction`.
    /// Default `14.0`. Consulted only when `evict_archived` is `true` — see
    /// that field's doc comment.
    pub archive_grace_days: f64,

    /// Cosine-similarity threshold above which two items are considered
    /// near-duplicates and merged. Default `0.95`.
    pub merge_similarity_threshold: f64,

    /// Whether to refit the [`crate::quantize::QuantizationCodebook`] (via
    /// [`crate::quantize::QuantizationCodebook::refit`]) using the current
    /// corpus as a fresh calibration sample. Ignored when
    /// `VectorBackendKind::Qdrant` is active (Qdrant handles its own
    /// quantization — see `PLAN.md`'s "Vector compression" row). Default
    /// `false`.
    pub recalibrate_quantizer: bool,

    /// Cosine similarity threshold above which two items are auto-merged via
    /// Layer 2 (semantic cosine) detection (independent of the lexical Jaccard
    /// Layer 1).  Only active when the `fastembed-onnx` feature is enabled and
    /// the vector backend provides stored embeddings via `get_embedding()`.
    /// Default `0.92`.
    pub cosine_merge_threshold: f64,

    /// Cosine similarity lower bound for Layer 3 LLM validation.  Pairs
    /// whose cosine similarity falls in `[cosine_llm_threshold,
    /// cosine_merge_threshold)` are forwarded to the optional LLM conflict
    /// validator (requires `llm` feature and a non-None `llm_config`).
    /// Default `0.75`.
    pub cosine_llm_threshold: f64,

    /// Whether to run the importance re-scoring pass (R4/R5): raise —
    /// never lower — `metadata.importance` for live items whose concepts
    /// recur across other live items. Makes **zero** LLM calls. Default
    /// `false`, so existing consolidation behaviour is unchanged unless
    /// explicitly asked for (R7).
    pub rescore_importance: bool,

    /// Whether to run the type-inference backfill pass (research #2 S1,
    /// register C36): for every live item that carries **no** `type:*`
    /// tag, infer one from the item's key path and existing tags, append
    /// it, and re-store the item. Makes **zero** LLM calls. Inference is
    /// conservative: an item is left untyped rather than guessed at, so
    /// `memories_typed` undercounts, never mislabels. Default `false` —
    /// existing consolidation behaviour is unchanged unless explicitly
    /// asked for.
    pub infer_types: bool,

    /// spec-07 (register C39 stage 6): whether to run the memory-synthesis
    /// pass (`AgentMemory::run_synthesis`) after Steps 1-5. Default `false`,
    /// so existing consolidation behaviour is unchanged unless explicitly
    /// asked for (N3): the actual synthesis run requires an LLM enhancer
    /// (`llm` feature) and is wired in `AgentMemory::consolidate`, not in
    /// this free function — this field only carries the request through.
    pub synthesise: bool,

    /// Optional LLM configuration override for this consolidation run.
    /// When `None`, falls back to any `llm_config` loaded by
    /// [`crate::memory::AgentMemory`] at construction time.  Ignored unless
    /// the `llm` feature is enabled.
    #[cfg(feature = "llm")]
    pub llm_config: Option<crate::llm::LlmConfig>,

    /// When `true`, disables the LLM enhancer (Layer 3) for this single
    /// consolidation run regardless of any startup or per-request
    /// `llm_config`.  Useful for running a fast decay/merge pass without
    /// incurring LLM call latency.  Default `false`.
    #[cfg(feature = "llm")]
    pub disable_llm: bool,

    /// spec-08: the only switch that permits permanent deletion. When
    /// `true`, `AgentMemory::consolidate` calls `AgentMemory::run_eviction`
    /// (condense each archived body past `archive_grace_days`, prove the
    /// condensation durable in both redb and the fulltext index, only then
    /// hard-delete). Default `false` — no caller that omits this field (or
    /// this whole struct) can ever trigger a hard delete, regardless of how
    /// short `archive_grace_days` is.
    pub evict_archived: bool,

    /// Cap on how much of the live set the DECAY step may archive in one run, as a fraction
    /// (Opus full codebase review 2026-12-16, F03f): a `decay_floor` slightly off — or a clock
    /// jump — could otherwise archive the whole store in one pass with no upper bound. The budget
    /// is `max(1, floor(live * fraction))`; when it is reached the step stops and logs a warning
    /// naming the cap. `0.0` disables the cap (only for an explicit full sweep).
    pub max_decay_archive_fraction: f64,

    /// DEF-052: total LLM calls allowed in one consolidation pass (`None` = unbounded legacy).
    /// When reached, remaining LLM-dependent steps are skipped and counted in
    /// `ConsolidationReport::llm_budget_skipped`; deterministic steps still run.
    pub llm_max_calls: Option<usize>,

    /// DEF-052: wall-clock deadline (seconds from pass start) after which no new LLM call is
    /// started (`None` = no deadline). Sets `ConsolidationReport::llm_deadline_hit` when hit.
    pub llm_deadline_secs: Option<u64>,
}

impl Default for ConsolidateOptions {
    fn default() -> Self {
        Self {
            half_life_days: 29.5,
            decay_floor: 0.05,
            archive_grace_days: 14.0,
            merge_similarity_threshold: 0.95,
            recalibrate_quantizer: false,
            cosine_merge_threshold: 0.92,
            cosine_llm_threshold: 0.75,
            rescore_importance: false,
            infer_types: false,
            synthesise: false,
            #[cfg(feature = "llm")]
            llm_config: None,
            #[cfg(feature = "llm")]
            disable_llm: false,
            evict_archived: false,
            max_decay_archive_fraction: 0.02,
            llm_max_calls: None,
            llm_deadline_secs: None,
        }
    }
}
