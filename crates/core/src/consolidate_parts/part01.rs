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

/// Summary of a single [`consolidate`] run, returned to callers (and, via
/// `agent-memory-server`, serialized as the `/v1/memory/consolidate`
/// response body per `PLAN.md`'s "REST API" section).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ConsolidationReport {
    /// Number of near-duplicate item pairs merged via Layer 1 (lexical
    /// Jaccard >= `merge_similarity_threshold`).
    pub duplicates_merged: usize,
    /// Number of near-duplicate item pairs merged via Layer 2 (cosine
    /// similarity >= `cosine_merge_threshold`) using stored ONNX embeddings.
    /// Zero when the `fastembed-onnx` feature is inactive or no stored
    /// embeddings are available.
    pub semantic_duplicates_merged: usize,
    /// Number of contradicting item pairs detected by the lexical
    /// [`crate::conflict::ConflictDetector`] — reported, not auto-resolved.
    pub conflicts_detected: usize,
    /// Number of lexical-conflict candidate pairs evaluated this run,
    /// i.e. pairs returned by [`crate::conflict::ConflictDetector::scan`]
    /// after the shared-concept / Jaccard / negation-window gates (at
    /// most [`crate::conflict::MAX_CANDIDATES`] per scan call).
    pub conflict_candidates_evaluated: usize,
    /// Whether any [`crate::conflict::ConflictDetector::scan`] call this
    /// run stopped at [`crate::conflict::MAX_CANDIDATES`] — when `true`,
    /// more candidates existed than were evaluated.
    pub conflict_candidates_capped: bool,
    /// Number of items whose importance was raised by the re-scoring
    /// pass. Always zero when
    /// [`ConsolidateOptions::rescore_importance`] is `false` (R6).
    pub memories_rescored: usize,
    /// Number of lexical-conflict candidates judged as false positives by
    /// the LLM validator.  Zero when `llm` feature is absent or no LLM
    /// config is provided.
    pub conflicts_false_positive: usize,
    /// Number of conflict candidates where the LLM returned a
    /// [`ConflictResolutionPlan`].
    pub conflicts_validated: usize,
    /// Number of candidate pairs submitted to the Layer 3 LLM validator this
    /// run (register C22). Zero means there was nothing to validate — a
    /// legitimate quiet night. Compare against `conflicts_validated`: when
    /// this is non-zero and `conflicts_validated` is zero, the validator
    /// failed and the run returns
    /// [`crate::error::Error::ValidationFailed`] instead of a report.
    pub validation_pairs_sent: usize,
    /// Candidate pairs whose LLM call failed outright — network error,
    /// timeout, non-2xx, or retries exhausted (register C22).
    pub validation_call_failures: usize,
    /// Candidate pairs whose LLM response could not be parsed into a plan —
    /// including the empty-body case from a truncated reasoning model
    /// (register C31).
    pub validation_unparseable: usize,
    /// Ambiguous cosine-lane pairs that exceeded the candidate cap and were
    /// NOT validated this run (register C37). Zero when the lane stayed
    /// within `MAX_CANDIDATES` — nonzero means more candidates existed than
    /// were evaluated; combine with `conflict_candidates_capped`.
    pub conflict_candidates_overflow: usize,
    /// Full resolution plans for each LLM-validated conflict pair.
    pub conflict_plans: Vec<ConflictResolutionPlan>,
    /// Number of Ollama API calls made during this consolidation run.
    pub llm_calls_made: usize,
    /// DEF-052: LLM-eligible steps skipped because the call budget or the deadline ran out.
    #[serde(default)]
    pub llm_budget_skipped: usize,
    /// DEF-052: true when the wall-clock deadline stopped at least one LLM call.
    #[serde(default)]
    pub llm_deadline_hit: bool,
    /// Number of items moved from `ITEMS` into `ARCHIVE` this run (due to
    /// decayed importance falling below `decay_floor`, or as a result of a
    /// merge).
    pub memories_archived: usize,
    /// Number of items pinned (tagged with `pinned`) that were spared from
    /// archival despite meeting the decay condition. Incremented once per
    /// archive candidate skipped because it is pinned.
    pub memories_pinned_skipped: usize,
    /// Number of items permanently removed from `ARCHIVE` this run (past
    /// `archive_grace_days`).
    pub memories_hard_deleted: usize,
    /// Whether the quantization codebook was refit this run (always
    /// `false` if `ConsolidateOptions::recalibrate_quantizer` was `false`,
    /// or if a `QdrantBackend` is active).
    pub quantizer_recalibrated: bool,

    /// Whether the vector index was rebuilt to compact soft-deleted
    /// (tombstone) entries. The `HnswBackend` rebuilds when deleted
    /// entries exceed 20% of the live set; other backends return `false`.
    pub tombstone_rebuild_triggered: bool,

    // ------------------------------------------------------------------
    // plan-application counters (populated by apply_plans — llm feature)
    // ------------------------------------------------------------------
    /// Number of conflict pairs where a "merge" plan was successfully
    /// executed (LLM synthesised merged content, canonical key written,
    /// absorbed key archived).  Zero when the `llm` feature is absent.
    pub plans_merged: usize,
    /// Number of items archived as a direct result of applying conflict
    /// resolution plans (archive_a / archive_b / deprecate_a / deprecate_b
    /// actions, plus the absorbed item from each merge).  Zero when the
    /// `llm` feature is absent.
    pub plans_archived: usize,
    /// Number of items that had the `#conflict` tag added because their
    /// plan's `recommended_action` was `tag_conflict`.  Zero when the `llm`
    /// feature is absent.
    pub plans_tagged: usize,
    /// Number of plans whose `recommended_action` was not recognisable as any
    /// known action, even after normalising prose answers (register C23).
    /// A non-zero value means the model answered outside the vocabulary.
    pub plans_unrecognized: usize,
    /// Number of plans that were **not** applied automatically: either the
    /// model marked them `auto_resolvable: false`, or their action is outside
    /// [`AUTO_APPLICABLE_ACTIONS`] (the destructive one-sided archives).
    /// Counted so a withheld plan is visible rather than silent (C23).
    pub plans_not_auto_applicable: usize,
    /// Withheld plans persisted to the review inbox (topic `amem-hold`,
    /// tag `#conflict-hold`) during this run (register C38). One item per
    /// refused plan; keys are pair-derived so re-runs overwrite, not
    /// duplicate. Review with the normal retrieval surface
    /// (`/v1/memory/amem-hold/catalog`).
    pub plans_held_inbox: usize,
    /// Number of `merge` plans that reached synthesis but could not be
    /// executed — the LLM call failed, or its reply carried no parseable
    /// `merged_content`. Previously this path incremented nothing at all, so
    /// `plans_merged = 0` was indistinguishable from "nothing to merge" (C23).
    pub plans_merge_synthesis_failed: usize,
    /// Register C67: writes the consolidation attempted and LOST.
    ///
    /// Every other counter in this struct is incremented only when its write
    /// succeeded, so a failed write used to move nothing at all: work that was
    /// attempted and lost was indistinguishable from work that was never
    /// proposed. Non-zero means the run did NOT do everything it reported
    /// attempting.
    ///
    /// Reachable via the `tag_conflict` path and the withheld-plan inbox
    /// (`plans_held_inbox`). The `archive_*` arms also count now, but note they
    /// are UNREACHABLE by construction: [`AUTO_APPLICABLE_ACTIONS`] does not
    /// contain them (a deliberate safety decision, asserted by
    /// `destructive_actions_are_never_auto_applied`), so `plans_archived` is
    /// always zero. The counting there is defensive, not a live path — do not
    /// cite `plans_archived` as a production risk.
    pub write_failures: usize,

    // ------------------------------------------------------------------
    // lint pass results (populated by run_lint_pass)
    // ------------------------------------------------------------------
    /// List of lint issues detected during this consolidation pass.
    /// Includes orphaned items, stale high-importance items, and
    /// unclassified (missing type tag) items. Read-only; items are never
    /// modified or archived based on lint results.
    pub lint_issues: Vec<LintIssue>,

    /// Number of live items that had an inferred `type:*` tag appended by
    /// the type-inference backfill pass (research #2 S1). Zero when
    /// [`ConsolidateOptions::infer_types`] is `false`. Items left
    /// untyped by the conservative rules remain visible as `MissingType`
    /// lint issues — the pass undercounts, never mislabels.
    pub memories_typed: usize,

    // ------------------------------------------------------------------
    // spec-07 (register C39 stage 6): memory synthesis.
    // ------------------------------------------------------------------
    /// Full counters from the synthesis pass (`AgentMemory::run_synthesis`),
    /// zero-valued when `ConsolidateOptions::synthesise` is `false` (N3).
    #[serde(default)]
    pub synthesis: crate::synthesis::SynthesisReport,
    /// Candidate merge pairs skipped at Layer 1, Layer 2, or the LLM
    /// `"merge"` plan arm because they were a synthesis/source citation
    /// pair (spec-07 R12) — never counted as `merge_synthesis_failed`.
    #[serde(default)]
    pub synthesis_merge_guarded: usize,

    // ------------------------------------------------------------------
    // register C68: LLM `merge` plans rewrite the canonical key's content
    // via the free `apply_merge` fn, which has no embedder and so cannot
    // re-index vector/fulltext/graph state. `AgentMemory::consolidate`
    // re-indexes each key below (via `store_insight`) after this report
    // comes back from the free `consolidate` function.
    // ------------------------------------------------------------------
    /// Canonical keys rewritten by a successful LLM `merge` plan this run
    /// (populated by `apply_plans`). Zero when the `llm` feature is absent
    /// or no merge plans were applied.
    #[serde(default)]
    pub merged_keys: Vec<String>,
    /// Number of `merged_keys` successfully re-indexed (vector + fulltext +
    /// graph) by `AgentMemory::consolidate`.
    #[serde(default)]
    pub merges_reindexed: usize,
    /// Number of `merged_keys` whose re-index attempt failed. Never
    /// swallowed — each failure also logs a `tracing::warn!`.
    #[serde(default)]
    pub merges_reindex_failed: usize,

    // ------------------------------------------------------------------
    // register C71: C68 fixed the ONE instance (the LLM merge path) of a
    // whole CLASS of bug. `tag_conflict_pair`, `persist_inferred_types`, and
    // the Layer 1/2 duplicate-merge blocks all rewrite an item's content
    // and/or tag set via `RedbStore::store_item` directly — no embedder is
    // reachable at those call sites — so the fulltext `key_terms` field
    // (which indexes tags: `FulltextIndex::identity_terms_text`, C53c) goes
    // stale. `retrieve_by_tag` still finds the item via `TAG_INDEX`, but a
    // fulltext/`search`/`search_with_type` query built from the new tag
    // text does not. Layer 1/2 merges reuse `merged_keys` above (they are
    // genuine merges, same shape as the LLM merge path); a tag-only rewrite
    // is NOT a merge, so it gets its own counters here rather than
    // overloading `merged_keys` — folding a retag into `merges_reindexed`
    // would make that counter lie about how many merges actually happened
    // (R2).
    // ------------------------------------------------------------------
    /// Keys whose tag set changed via a tag-only rewrite this run (conflict
    /// tagging in `tag_conflict_pair`, or the type-inference backfill in
    /// `persist_inferred_types`). Re-indexed by `AgentMemory::consolidate`
    /// via `store_insight`, the same way as `merged_keys`.
    #[serde(default)]
    pub stale_tag_keys: Vec<String>,
    /// Number of `stale_tag_keys` successfully re-indexed (vector + fulltext
    /// + graph).
    #[serde(default)]
    pub stale_tag_reindexed: usize,
    /// Number of `stale_tag_keys` whose re-index attempt failed. Never
    /// swallowed — each failure also logs a `tracing::warn!`.
    #[serde(default)]
    pub stale_tag_reindex_failed: usize,

    // ------------------------------------------------------------------
    // spec-08: condense-before-evict.
    // ------------------------------------------------------------------
    /// Full counters from the eviction pass (`AgentMemory::run_eviction`),
    /// zero-valued when `ConsolidateOptions::evict_archived` is `false`
    /// (N3) — the only switch that permits permanent deletion.
    #[serde(default)]
    pub eviction: crate::condense::EvictionReport,
    /// Live items excluded from this run's corpus snapshot because they are
    /// condensations (`crate::condense::is_condensation`) — never linted,
    /// merged, conflict-scanned, re-scored, typed, or decay-archived (R12).
    #[serde(default)]
    pub condensations_excluded: usize,

    // ------------------------------------------------------------------
    // register C77: archive-overwrite observability.
    // ------------------------------------------------------------------
    /// Number of times THIS run's `archive_item` calls replaced a body
    /// already sitting in `ARCHIVE` for the same key (the archive -> restore
    /// -> archive sequence). A raw count for this run only — derived as the
    /// delta of `RedbStore::archive_overwrite_count()` across the run, not a
    /// running sum or a rate. Represents a *would-be data loss the run
    /// caused*, not a merge/re-index/deletion it performed, so it is never
    /// folded into `memories_archived` or any other total. Non-zero means
    /// this run silently replaced at least one earlier archived body.
    #[serde(default)]
    pub archive_overwrites: usize,

    /// DEF-032e: number of snapshot-based rewrites (merge, rescore, type inference,
    /// conflict tag, decay archive) REFUSED by the timestamp compare-and-swap because the
    /// live item changed since the snapshot was taken. A refused rewrite leaves the live
    /// item untouched; it is not counted as a merge/archive/rescored either.
    #[serde(default)]
    pub skipped_stale_snapshot: usize,
}
