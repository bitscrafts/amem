//! Data lifecycle / consolidation engine: importance-weighted decay,
//! duplicate merging, archive-before-hard-delete eviction, and (optionally)
//! quantizer recalibration. Matches `PLAN.md`'s "Data lifecycle" row:
//! "`consolidate()`: importance / merge / decay / eviction,
//! archive-before-hard-delete — Matches 2026 agent-memory consolidation
//! consensus (SSGM, YantrikDB `think()`)".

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
}

/// Determine the more permissive of two [`MemoryScope`] values.
///
/// Precedence (most to least permissive): `Global` > `Shared` > `Topic`.
/// Two different `Topic` values are promoted to `Shared` containing both.
fn more_permissive_scope(a: &MemoryScope, b: &MemoryScope) -> MemoryScope {
    match (a, b) {
        (MemoryScope::Global, _) | (_, MemoryScope::Global) => MemoryScope::Global,
        (MemoryScope::Shared(a_topics), MemoryScope::Shared(b_topics)) => {
            let mut combined = a_topics.clone();
            combined.extend(b_topics.iter().cloned());
            combined.dedup();
            MemoryScope::Shared(combined)
        }
        (MemoryScope::Shared(topics), _) | (_, MemoryScope::Shared(topics)) => {
            MemoryScope::Shared(topics.clone())
        }
        (MemoryScope::Topic(a_t), MemoryScope::Topic(b_t)) => {
            if a_t == b_t {
                MemoryScope::Topic(a_t.clone())
            } else {
                MemoryScope::Shared(vec![a_t.clone(), b_t.clone()])
            }
        }
    }
}

/// Compute cosine similarity between two equal-length `f32` slices.
///
/// Returns `0.0` if either vector has zero magnitude (avoids divide-by-zero).
/// Used by the Layer 2 semantic duplicate detection pass in [`consolidate`].
/// That pass is gated on the `fastembed-onnx` feature, so without it this
/// helper has no callers — allow `dead_code` in that configuration only.
#[cfg_attr(not(feature = "fastembed-onnx"), allow(dead_code))]
#[inline]
fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    debug_assert_eq!(a.len(), b.len(), "cosine_similarity: dimension mismatch");
    let mut dot = 0.0f32;
    let mut norm_a = 0.0f32;
    let mut norm_b = 0.0f32;
    for (&ai, &bi) in a.iter().zip(b.iter()) {
        dot += ai * bi;
        norm_a += ai * ai;
        norm_b += bi * bi;
    }
    let denom = norm_a.sqrt() * norm_b.sqrt();
    if denom < f32::EPSILON {
        0.0
    } else {
        (dot / denom).clamp(-1.0, 1.0)
    }
}

// ---------------------------------------------------------------------------
// Plan application helpers (compiled only with the llm feature)
// ---------------------------------------------------------------------------

/// Summary counters produced by [`apply_plans`].
///
/// The three `*_failed`/`*_skipped` fields exist so that a plan which does
/// **not** take effect is visible rather than silent (register C23). Before
/// them, `apply_plans` had three independent paths that dropped a plan without
/// incrementing anything, so `plans_merged = 0` was indistinguishable from
/// "there was nothing to merge".
#[cfg(feature = "llm")]
#[derive(Default)]
struct ApplyPlansResult {
    merged: usize,
    archived: usize,
    tagged_conflict: usize,
    /// Plans whose `recommended_action` matched no known action, even after
    /// normalisation — the model answered with something unrecognisable.
    unrecognized: usize,
    /// Plans whose action **is** known but which the code declined to apply
    /// automatically (see [`AUTO_APPLICABLE_ACTIONS`]), or which the model
    /// itself marked `auto_resolvable: false`.
    not_auto_applicable: usize,
    /// Plans that selected `merge` and reached synthesis, but for which the
    /// merge could not be produced (LLM call failed, or the reply carried no
    /// parseable `merged_content`). Previously this was completely silent.
    merge_synthesis_failed: usize,
    /// spec-07 R12: `merge` plans skipped because the pair is a
    /// synthesis/source citation pair — never counted as
    /// `merge_synthesis_failed`.
    synthesis_merge_guarded: usize,
    /// Canonical keys rewritten by a successful `apply_merge` this run.
    /// `apply_merge` has no embedder and writes only the `redb` record
    /// (register C68); `AgentMemory::consolidate` re-indexes each of these
    /// keys (vector + fulltext + graph) after this function returns.
    merged_keys: Vec<String>,
    /// Keys that gained the `#conflict` tag via `tag_conflict_pair` this run
    /// (register C71) — see `ConsolidationReport::stale_tag_keys`.
    stale_tag_keys: Vec<String>,
    /// Register C67: plans whose write to the store FAILED.
    ///
    /// Every counter above is incremented only when its write succeeded, so
    /// before this field a failed write moved no counter at all: a plan that
    /// was applied and lost was indistinguishable from a plan that was never
    /// proposed. `archived` in particular is the dangerous one — a failed
    /// `archive_a` leaves the memory live and un-counted.
    write_failures: usize,
}

/// The action tokens [`apply_plans`] understands.
///
/// Used both to normalise the model's answer and to classify an unrecognised
/// one, so a new action cannot be added to one list and forgotten in the
/// other.
#[cfg(feature = "llm")]
const KNOWN_ACTIONS: &[&str] = &[
    "keep_both",
    "archive_a",
    "archive_b",
    "deprecate_a",
    "deprecate_b",
    "tag_conflict",
    "merge",
];

/// The actions this code will apply automatically — the allowlist, derived in
/// code rather than taken from the model's own `auto_resolvable` claim
/// (register C23(b)).
///
/// Included:
/// - `keep_both` — a no-op; nothing is written.
/// - `tag_conflict` — additive: appends a `#conflict` tag, removes nothing.
/// - `merge` — consolidates two items and archives the absorbed one, which
///   remains recoverable for `archive_grace_days`.
///
/// Deliberately **excluded**: `archive_a`/`archive_b`/`deprecate_a`/
/// `deprecate_b`. A one-sided archive is destructive, and the model that
/// recommends it also marked `auto_resolvable: true` for **45,462 of 45,562**
/// measured plans — so its self-authorisation carries no signal at all. Those
/// plans are now counted in `not_auto_applicable` and left for a human or a
/// future review surface, rather than silently executed on the model's word.
///
/// `mark_conditional` and `update_a`/`update_b` appear in the prompt's action
/// list but are not implemented; they fall to `unrecognized` if the model
/// selects them, which is the honest report.
#[cfg(feature = "llm")]
const AUTO_APPLICABLE_ACTIONS: &[&str] = &["keep_both", "tag_conflict", "merge"];

/// Extract a canonical action token from the model's raw `recommended_action`.
///
/// The model frequently answers with **prose** rather than a bare token —
/// across 45,562 measured plans, 20 genuine `merge` answers arrived as
/// `"merge — …"` and were dropped into the `_ =>` catch-all because the
/// matcher compared with exact string equality (register C23(a)).
///
/// Returns `None` when the answer is not recognisable as any known action.
/// A leading token that merely *starts* like an action does not match
/// (`"merging"` is not `"merge"`), so this cannot manufacture a decision the
/// model did not make.
#[cfg(feature = "llm")]
fn normalize_action(raw: &str) -> Option<&'static str> {
    let lowered = raw.trim().to_ascii_lowercase();

    // Exact match first — the common, well-behaved case.
    if let Some(a) = KNOWN_ACTIONS.iter().copied().find(|a| lowered == *a) {
        return Some(a);
    }

    // Otherwise take the leading token, splitting on anything that is not
    // part of an action name (so `"merge — …"`, `"merge: because …"` and
    // `"`merge`"` all resolve), and require an exact match against it.
    let lead = lowered
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .find(|s| !s.is_empty())?;
    KNOWN_ACTIONS.iter().copied().find(|a| *a == lead)
}

/// Write the merged content into the canonical key and archive the absorbed one.
///
/// Write order: merged content first (so the canonical key is always
/// consistent), then archive.  If the archive step fails after the write, the
/// merged content is still correct — the absorbed item stays accessible and
/// will be cleaned up on the next consolidation pass.
///
/// Returns the canonical key that was rewritten. This function has no
/// embedder, so it writes only the `redb` record (register C68) — the
/// caller (`AgentMemory::consolidate`, which does have an embedder) uses the
/// returned key to re-index the vector/fulltext/graph state afterwards.
#[cfg(feature = "llm")]
async fn apply_merge(
    store: &RedbStore,
    a: &MemoryItem,
    b: &MemoryItem,
    merged: &MergedContent,
) -> crate::error::Result<(String, bool)> {
    // Determine which key is canonical and which to absorb.
    let (canonical, absorbed) = if merged.canonical_key == a.key {
        (a, b)
    } else {
        (b, a)
    };

    // Build merged metadata from the canonical item.
    let mut metadata = canonical.metadata.clone();
    metadata.tags = merged.tags.clone();
    // spec-03 (opus re-review #3): the model's `merged.tags` REPLACED the
    // canonical item's tags, so a merge silently dropped `pinned` and every
    // `type:` tag — reverting the survivor to the 29.5d default and losing its
    // protection. Carry both across.
    for t in canonical
        .metadata
        .tags
        .iter()
        .filter(|t| *t == "pinned" || t.starts_with(crate::types::TYPE_TAG_PREFIX))
    {
        if !metadata.tags.iter().any(|m| m == t) {
            metadata.tags.push(t.clone());
        }
    }
    metadata.timestamp = Utc::now();

    // F03a (Opus full codebase review 2026-12-16): the canonical item's pre-merge body is preserved
    // in ARCHIVE_VERSIONS before the overwrite — previously it was replaced with the LLM text and
    // kept nowhere else.
    tokio::task::block_in_place(|| store.archive_version(canonical))?;

    // Construct and persist the merged item (overwrites canonical key in place).
    let merged_item = MemoryItem {
        key: canonical.key.clone(),
        content: merged.merged_content.clone(),
        metadata,
    };
    tokio::task::block_in_place(|| store.store_item(&merged_item))?;

    // Archive the absorbed key. F03b: a failure here is LOGGED and reported, never swallowed: the
    // canonical item has already been overwritten, so the caller must still re-index it.
    let absorbed_archived = match tokio::task::block_in_place(|| store.archive_item(&absorbed.key))
    {
        Ok(()) => true,
        Err(error) => {
            tracing::error!(
                absorbed = %absorbed.key,
                canonical = %merged_item.key,
                error = %error,
                "merge applied but archiving the absorbed key FAILED — the absorbed item is still live"
            );
            false
        }
    };

    Ok((merged_item.key, absorbed_archived))
}

/// Tag both items in a `tag_conflict` plan with the `#conflict` tag by
/// re-storing them with updated metadata.
///
/// Returns `(re-tagged count (0, 1, or 2), keys whose tag set actually
/// GAINED `#conflict` this call)`. The second list feeds
/// `ConsolidationReport::stale_tag_keys` (register C71): `store_item` has no
/// embedder, so it cannot refresh the fulltext `key_terms` field, which
/// indexes tags — only keys with a genuinely NEW tag need that repair; an
/// item that already carried `#conflict` was re-written but its index was
/// already correct.
#[cfg(feature = "llm")]
async fn tag_conflict_pair(
    store: &RedbStore,
    plan: &ConflictResolutionPlan,
    items_by_key: &HashMap<String, MemoryItem>,
) -> (usize, Vec<String>, usize) {
    let mut count = 0usize;
    let mut newly_tagged_keys = Vec::new();
    let mut failures = 0usize;
    for key in [&plan.key_a, &plan.key_b] {
        if let Some(item) = items_by_key.get(key.as_str()) {
            let mut updated = item.clone();
            let newly_tagged = !updated.metadata.tags.contains(&"conflict".to_string());
            if newly_tagged {
                updated.metadata.tags.push("conflict".to_string());
                updated.metadata.tags.sort();
            }
            // Register C67: a FAILED write used to move no counter at all.
            // `count` is "items that carry the tag now", so it must not be
            // incremented on failure — but the failure itself is counted.
            // The error is reduced to a `String` so the per-call failure can be
            // counted here instead of propagating out of the closure.
            let res = tokio::task::block_in_place(|| {
                store.store_item(&updated).map_err(|e| e.to_string())
            });
            match res {
                Ok(()) => {
                    count += 1;
                    if newly_tagged {
                        newly_tagged_keys.push(updated.key.clone());
                    }
                }
                Err(e) => {
                    failures += 1;
                    tracing::warn!(
                        key = %updated.key,
                        reason = %e,
                        "conflict tag write failed — the item does NOT carry \
                         `conflict` and its index entry is unchanged"
                    );
                }
            }
        }
    }
    (count, newly_tagged_keys, failures)
}

/// Apply all `auto_resolvable` plans from an LLM validation pass.
///
/// # Sequential execution
///
/// `redb` is single-writer: every `store_item`, `archive_item`, and
/// `store_item` call opens its own write transaction.  Plans are processed
/// one at a time inside the same async task to avoid any concurrent write
/// attempts.
///
/// # Parameters
///
/// - `store` — the `redb`-backed store (all writes go through its API).
/// - `plans` — the full `ConflictResolutionPlan` list; only entries with
///   `auto_resolvable == true` are acted upon.
/// - `enhancer` — the LLM enhancer, needed for "merge" action synthesis.
/// - `items_by_key` — snapshot of `MemoryItem`s built from the LLM
///   candidate pairs (used for content/metadata lookups without extra I/O).
#[cfg(feature = "llm")]
async fn apply_plans(
    store: &RedbStore,
    plans: &[ConflictResolutionPlan],
    enhancer: Option<&dyn crate::llm::validator::ConsolidationEnhancer>,
    items_by_key: &HashMap<String, MemoryItem>,
) -> ApplyPlansResult {
    let mut result = ApplyPlansResult::default();
    // F03d (Opus full codebase review 2026-12-16): a key consumed by an earlier plan (merged away
    // or archived) must not be consumed again by a later plan in the same batch.
    let mut consumed: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut skipped_consumed = 0usize;

    for plan in plans {
        // Normalise the model's answer before matching. Exact-token equality
        // dropped 20 genuine `merge` plans whose answer was prose (`"merge —
        // …"`) into the catch-all, uncounted (register C23(a)).
        let Some(action) = normalize_action(&plan.recommended_action) else {
            result.unrecognized += 1;
            continue;
        };

        // The allowlist is derived in code, NOT from the model's own
        // `auto_resolvable` claim: that field returned `true` for 45,462 of
        // 45,562 measured plans, so it carries no signal about safety
        // (register C23(b)). A plan the code declines is counted, not
        // silently dropped — including one the model itself refused
        // (`auto_resolvable: false`) for a destructive action.
        if !plan.auto_resolvable || !AUTO_APPLICABLE_ACTIONS.contains(&action) {
            result.not_auto_applicable += 1;
            continue;
        }

        // A plan touching a key an earlier plan already consumed is skipped (counted, not silent).
        if consumed.contains(&plan.key_a) || consumed.contains(&plan.key_b) {
            skipped_consumed += 1;
            continue;
        }

        match action {
            "keep_both" => {
                // No-op — both items remain unchanged. Still a successful
                // application: the plan's instruction was honoured.
            }
            "archive_a" | "deprecate_a" => {
                // Register C67: the failure branch used to be silent, so a plan
                // that was applied and LOST looked identical to a plan that was
                // never proposed — and the memory stayed live either way.
                // NOTE: unreachable by construction — `archive_a` is not in
                // `AUTO_APPLICABLE_ACTIONS` — so this is defensive, not a live
                // path. `map_err` renders the error as a `String` so the
                // failure is counted per-call instead of propagating.
                match tokio::task::block_in_place(|| {
                    store.archive_item(&plan.key_a).map_err(|e| e.to_string())
                }) {
                    Ok(()) => result.archived += 1,
                    Err(e) => {
                        result.write_failures += 1;
                        tracing::warn!(
                            key = %plan.key_a, action = %action, reason = %e,
                            "archive plan failed — the item is still live"
                        );
                    }
                }
            }
            "archive_b" | "deprecate_b" => {
                match tokio::task::block_in_place(|| {
                    store.archive_item(&plan.key_b).map_err(|e| e.to_string())
                }) {
                    Ok(()) => {
                        result.archived += 1;
                        consumed.insert(plan.key_b.clone());
                        consumed.insert(plan.key_a.clone());
                    }
                    Err(e) => {
                        result.write_failures += 1;
                        tracing::warn!(
                            key = %plan.key_b, action = %action, reason = %e,
                            "archive plan failed — the item is still live"
                        );
                    }
                }
            }
            "tag_conflict" => {
                let (tagged, newly_tagged_keys, failures) =
                    tag_conflict_pair(store, plan, items_by_key).await;
                result.tagged_conflict += tagged;
                result.write_failures += failures;
                result.stale_tag_keys.extend(newly_tagged_keys);
            }
            "merge" => {
                // Destructure into a flat Option tuple to avoid nested if-let.
                let maybe = match (
                    enhancer,
                    items_by_key.get(plan.key_a.as_str()),
                    items_by_key.get(plan.key_b.as_str()),
                ) {
                    (Some(enh), Some(a), Some(b)) => Some((enh, a, b)),
                    _ => None,
                };
                let Some((enh, a, b)) = maybe else {
                    // A merge plan whose items are not in the snapshot cannot
                    // be synthesised — previously an entirely silent path.
                    result.merge_synthesis_failed += 1;
                    continue;
                };

                // spec-07 R12: never merge a synthesis into its own source.
                if crate::synthesis::is_citation_pair(a, b) {
                    result.synthesis_merge_guarded += 1;
                    continue;
                }

                let maybe_merged = enh.synthesise_merge(a, b, &plan.explanation).await;
                match maybe_merged {
                    None => {
                        // Synthesis failed or returned no parseable `merged_content`
                        // (the model omits `merged_content` under a tight token
                        // budget — register C32). Counted, never silent.
                        result.merge_synthesis_failed += 1;
                    }
                    Some(merged) => {
                        // F03b: apply_merge's error is handled, not swallowed with `.ok()` — a
                        // half-applied merge used to be counted as a synthesis failure while the
                        // canonical body had ALREADY been overwritten and was never re-indexed.
                        match apply_merge(store, a, b, &merged).await {
                            Ok((canonical_key, absorbed_archived)) => {
                                result.merged += 1;
                                if absorbed_archived {
                                    result.archived += 1;
                                } else {
                                    result.write_failures += 1;
                                }
                                consumed.insert(plan.key_a.clone());
                                consumed.insert(plan.key_b.clone());
                                // Register C68: apply_merge has no embedder, so the
                                // rewritten key is not yet re-indexed — collect it so
                                // AgentMemory::consolidate can re-index it via
                                // store_insight after this function returns.
                                result.merged_keys.push(canonical_key);
                            }
                            Err(error) => {
                                tracing::error!(
                                    key_a = %plan.key_a,
                                    key_b = %plan.key_b,
                                    error = %error,
                                    "merge plan FAILED while applying — counted, not swallowed"
                                );
                                result.write_failures += 1;
                            }
                        }
                    }
                }
            }
            // `KNOWN_ACTIONS` and this match are kept in step by the
            // catch-all: any action added to the const without an arm here
            // surfaces as unrecognized rather than being quietly ignored.
            _ => result.unrecognized += 1,
        }
    }

    if skipped_consumed > 0 {
        tracing::info!(
            skipped_consumed,
            "consolidate: plans skipped — their keys were already consumed by an earlier plan"
        );
    }
    result
}

/// Run one full consolidation pass over `store`/`vector`, per `opts`.
///
/// # Algorithm
///
/// 1. **Layer 1 — Lexical duplicate merge**: Jaccard similarity over
///    extracted concepts >= `opts.merge_similarity_threshold` (default 0.95).
/// 2. **Layer 2 — Semantic duplicate merge** (`fastembed-onnx` feature):
///    Cosine similarity >= `opts.cosine_merge_threshold` (default 0.92) using
///    stored ONNX embeddings retrieved via `vector.get_embedding()`.
/// 3. **Conflict detection + Layer 3 optional LLM validation**: run
///    [`crate::conflict::ConflictDetector::scan`] over same-topic items.  If
///    `enhancer` is `Some` (requires `llm` feature), candidate pairs with
///    cosine in `[cosine_llm_threshold, cosine_merge_threshold)` are forwarded
///    to the LLM for semantic validation.
/// 4. **Importance re-scoring** (opt-in, `opts.rescore_importance`): a
///    pure, LLM-free pass raises — never lowers — importance for items
///    whose concepts recur across other live items
///    (`max(current, 0.85 * score)`, idempotent).
/// 5. **Decay-based archival**: items whose decayed importance falls below
///    `opts.decay_floor` are archived.
/// 6. **Eviction**: archived items past `opts.archive_grace_days` are
///    hard-deleted.
/// 7. **Optional recalibration**: handled by `AgentMemory::consolidate`,
///    not here.
///
/// ## Lint pass
///
/// Run the lint pass over the corpus: detects orphaned items, stale
/// high-importance items, and items missing type classification.
/// This is a read-only pass — no items are modified or archived.
fn run_lint_pass(corpus: &HashMap<String, MemoryItem>) -> Result<Vec<LintIssue>> {
    let mut issues = Vec::new();
    let now = Utc::now();
    const HIGH_IMPORTANCE_THRESHOLD: f32 = 0.8;
    const STALE_DAYS_THRESHOLD: i64 = 90;

    for item in corpus.values() {
        // Rule 1: Orphan — no tags, no related_topics, Topic scope
        if item.metadata.tags.is_empty()
            && item.metadata.related_topics.is_empty()
            && matches!(&item.metadata.scope, MemoryScope::Topic(_))
        {
            issues.push(LintIssue {
                key: item.key.clone(),
                kind: LintIssueKind::Orphan,
                description:
                    "Orphaned item: no tags, no related topics, and topic-scoped. Consider adding tags or linking to related topics.".to_string(),
            });
        }

        // Rule 2: HighImportanceStale — importance > 0.8 and age > 90 days
        if item.metadata.importance > HIGH_IMPORTANCE_THRESHOLD {
            let age = now.signed_duration_since(item.metadata.timestamp);
            if age.num_days() > STALE_DAYS_THRESHOLD {
                issues.push(LintIssue {
                    key: item.key.clone(),
                    kind: LintIssueKind::HighImportanceStale,
                    description: format!(
                        "High-importance item is stale: importance {:.2}, age {} days. Review for archival or revalidation.",
                        item.metadata.importance,
                        age.num_days()
                    ),
                });
            }
        }

        // Rule 3: MissingType — no tag starting with "type:"
        if !item
            .metadata
            .tags
            .iter()
            .any(|t| t.starts_with(crate::types::TYPE_TAG_PREFIX))
        {
            issues.push(LintIssue {
                key: item.key.clone(),
                kind: LintIssueKind::MissingType,
                description: "Unclassified item: no type: tag. Consider adding a type: tag (e.g., type:finding, type:paper, type:benchmark).".to_string(),
            });
        }
    }

    Ok(issues)
}

/// Weight applied to the recurrence score when re-scoring importance:
/// a machine-derived raise can never exceed `0.85 * score < 0.85`, so it
/// can never outrank a human- or orchestrator-set high importance (R5).
/// spec-03 follow-up (opus re-review #3): which of a duplicate pair survives a
/// merge. `pinned` beats importance, because `pinned` otherwise only guarded the
/// decay path — a pinned item with the lower importance was archived by a merge,
/// silently defeating the protection.
///
/// With neither or both pinned, the higher-importance item wins (unchanged).
pub fn merge_winner_is_a(a: &crate::types::MemoryItem, b: &crate::types::MemoryItem) -> bool {
    let (pa, pb) = (
        a.metadata.tags.iter().any(|t| t == "pinned"),
        b.metadata.tags.iter().any(|t| t == "pinned"),
    );
    if pa != pb {
        return pa;
    }
    a.metadata.importance >= b.metadata.importance
}

const RESCORE_SCORE_WEIGHT: f32 = 0.85;

/// Recurrence score for an item observed alongside `others` other live
/// items: `n / (1 + n)`, strictly inside `(0, 1)` — one other item is
/// weak evidence (0.5), many are strong (approaching 1).
fn recurrence_score(others: usize) -> f32 {
    others as f32 / (1.0 + others as f32)
}

/// Pure importance re-scoring pass (R4/R5): compute, for every item in
/// `corpus`, a re-scored importance
/// `clamp(max(current, 0.85 * score), 0.0, 1.0)` where `score` derives
/// from how many OTHER live items share at least one of the item's
/// concepts. The pass raises but never lowers, and taking the maximum
/// (instead of adding) makes consecutive passes over an unchanged corpus
/// idempotent. Pure: no store, no vector backend, no LLM enhancer, no
/// I/O — callers persist the results.
///
/// Items with no concepts (or no recurring concepts) score 0 and keep
/// their current importance; nothing is archived by this pass.
fn rescored_importances(
    corpus: &HashMap<String, MemoryItem>,
    concepts_by_key: &HashMap<String, HashSet<String>>,
) -> HashMap<String, f32> {
    // O(n) recurrence index: concept -> keys of live items containing it.
    let mut concept_keys: HashMap<&str, Vec<&str>> = HashMap::new();
    for (key, concepts) in concepts_by_key {
        if !corpus.contains_key(key) {
            continue;
        }
        for concept in concepts {
            concept_keys
                .entry(concept.as_str())
                .or_default()
                .push(key.as_str());
        }
    }

    let mut out: HashMap<String, f32> = HashMap::with_capacity(corpus.len());
    for (key, item) in corpus {
        let current = item.metadata.importance;
        let mut others: HashSet<&str> = HashSet::new();
        if let Some(concepts) = concepts_by_key.get(key) {
            for concept in concepts {
                if let Some(keys) = concept_keys.get(concept.as_str()) {
                    for other in keys {
                        if *other != key.as_str() {
                            others.insert(*other);
                        }
                    }
                }
            }
        }
        let score = recurrence_score(others.len());
        // max(current, 0.85 * score): the pass RAISES but never lowers,
        // and taking the maximum (instead of adding) makes a second pass
        // over an unchanged corpus a no-op — the pass is idempotent (R5).
        let new = current.max(RESCORE_SCORE_WEIGHT * score).clamp(0.0, 1.0);
        out.insert(key.clone(), new);
    }
    out
}

/// Persist the re-scored importances (R4): re-store each raised item via
/// [`RedbStore::store_item`] — which serialises the `MemoryItem` verbatim,
/// so `metadata.timestamp` (the item's age, and with it its decay and
/// query-time ranking) is preserved. Write errors fail loudly (`?`), never
/// silently; items written before a failure stay written.
///
/// Counts per-stage so a silent zero is visible.
/// redb `Error` is large but infrequently constructed, matching the
/// surrounding store-call-site convention in this file.
fn persist_rescored(
    store: &RedbStore,
    resolved: &mut HashMap<String, MemoryItem>,
    rescored: HashMap<String, f32>,
    report: &mut ConsolidationReport,
) -> Result<()> {
    for (key, new_importance) in rescored {
        let Some(item) = resolved.get(&key) else {
            continue;
        };
        if new_importance > item.metadata.importance {
            let mut updated = item.clone();
            updated.metadata.importance = new_importance;
            // metadata.timestamp is deliberately untouched (R4).
            tokio::task::block_in_place(|| store.store_item(&updated))?;
            resolved.insert(key, updated);
            report.memories_rescored += 1;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Type-inference backfill (research doc #2 S1, register C36).
//
// The nightly lint pass re-flags the same `MissingType` issues every night —
// 763 items at measurement time, 751 in the latest run — because nothing ever
// writes a type. This pass fixes the writer, not the report.
// ---------------------------------------------------------------------------

/// Conservative `type:*` inference for one untyped item, from evidence the
/// item itself carries: its key path segments and its existing tags.
///
/// Rules, in priority order (first match wins):
///   1. An existing tag names the type directly (`finding`, `paper`,
///      `spec`, `benchmark`, `incident`, `ops`, `decision`, `insight`,
///      `review`, `experiment`, `fix`, `task`) → `type:<tag>`. Empirically
///      the dominant signal: `#spec` (337), `#task` (408), `#fix` etc.
///      measured across the untyped population on 2026-09-21.
///   2. A key path segment that is itself a type word
///      (`finding/`, `incident/`, `ops/`, `fix/`, `rules/`, `specs/`,
///      `review/`, `research/`, `experiment/`) → `type:<singular>` —
///      measured on the same corpus as the second-strongest signal
///      (e.g. `workspace/specs` 372 items, `hermes/rules` 69).
///   3. An activity-ledger key (`workspace/activity/...`) → `type:activity`:
///      these are per-interaction ledger rows, a measured 492 items.
///
/// Anything else returns `None`: the item stays untyped and keeps its
/// `MissingType` lint issue. Precision over recall — a wrong `type:` tag is
/// worse than a missing one because `search_with_type` filters on it.
fn infer_type(key: &str, tags: &[String]) -> Option<String> {
    // Rule 1: a tag that IS a type name, verbatim.
    const TYPE_WORDS: &[&str] = &[
        "finding",
        "paper",
        "spec",
        "specs",
        "benchmark",
        "incident",
        "ops",
        "decision",
        "insight",
        "review",
        "experiment",
        "fix",
        "task",
        "architecture",
        "research",
        "rule",
        "rules",
        "validation",
        "strategy",
        "note",
        "doc",
    ];
    // A TYPE_WORD -> its canonical (singularised) type value.
    let canonical = |w: &str| -> String {
        match w {
            "specs" => "spec".to_string(),
            "rules" => "rule".to_string(),
            // `ops` is a word, not a plural: blind `trim_end_matches('s')`
            // produced `op`, which the retention ladder does not recognise, so
            // every typed amem/ops/... item silently fell to the default
            // half-life (opus re-review finding #1).
            "ops" => "ops".to_string(),
            other => other.trim_end_matches('s').to_string(),
        }
    };
    for tag in tags {
        let t = tag.trim_start_matches('#');
        if TYPE_WORDS.contains(&t) {
            return Some(canonical(t));
        }
    }

    // Rule 2/3: key path segments. Segment 2 (`a/b/...`) is the
    // classifier segment in every measured prefix family.
    let segments: Vec<&str> = key.split('/').collect();
    for seg in segments.iter().skip(1).take(2) {
        let seg = *seg;
        if TYPE_WORDS.contains(&seg) {
            return Some(canonical(seg));
        }
    }
    // Activity ledger keys: workspace/activity/<date>/...
    if segments.len() >= 2 && segments[0] == "workspace" && segments[1] == "activity" {
        return Some("activity".to_string());
    }
    // Item keys in a topic whose FIRST segment names the kind, used when
    // the topic itself is the family (e.g. key `research/...` in topic
    // `workspace`, `ops/...` in topic `amem`).
    if segments.len() > 1
        && segments
            .first()
            .is_some_and(|first| TYPE_WORDS.contains(first))
    {
        let first = segments.first().expect("len > 1 implies a first segment");
        return Some(canonical(first));
    }
    None
}

/// Persist inferred type tags: append `type:<t>` to each item's tags
/// (skipping items the rules could not type, and any item that already
/// carries the tag) and re-store via [`RedbStore::store_item`], which
/// refreshes `TAG_INDEX` alongside `ITEMS` — so `retrieve_by_tag` and
/// `search_with_type` see the backfilled tag immediately. `metadata.
/// timestamp` is untouched. Write errors fail loudly (`?`).
///
/// Write errors fail loudly (`?`); see `persist_rescored` for the same shape.
fn persist_inferred_types(
    store: &RedbStore,
    resolved: &mut HashMap<String, MemoryItem>,
    report: &mut ConsolidationReport,
) -> Result<()> {
    let keys: Vec<String> = resolved.keys().cloned().collect();
    for key in keys {
        let Some(item) = resolved.get(&key) else {
            continue;
        };
        let has_type = item
            .metadata
            .tags
            .iter()
            .any(|t| t.starts_with(crate::types::TYPE_TAG_PREFIX));
        if has_type {
            continue;
        }
        let Some(inferred) = infer_type(&key, &item.metadata.tags) else {
            continue;
        };
        let tag = crate::types::type_tag(&inferred);
        let mut updated = item.clone();
        // Append, never reorder: consolidation tags (#conflict) stay last.
        updated.metadata.tags.push(tag);
        // metadata.timestamp is deliberately untouched.
        tokio::task::block_in_place(|| store.store_item(&updated))?;
        // Register C71: `store_item` has no embedder, so the fulltext
        // `key_terms` field (which indexes tags) still reflects the
        // pre-backfill tag set. Collect the key so `AgentMemory::consolidate`
        // can re-index it via `store_insight`.
        report.stale_tag_keys.push(key.clone());
        resolved.insert(key, updated);
        report.memories_typed += 1;
    }
    Ok(())
}

pub async fn consolidate(
    store: &RedbStore,
    vector: &dyn VectorBackend,
    opts: &ConsolidateOptions,
    // spec-05 R6: the concept graph, when enabled. Used to (a) drop the
    // adjacency of items this pass archives (merge losers and decay evictions)
    // — which is C44, the drift that made the graph a record of items that no
    // longer exist — and (b) retire concepts that have become too common
    // (R5's inverse half). `None` when the graph is disabled, in which case
    // none of this is needed.
    graph: Option<&crate::graph::ConceptGraph>,
    #[cfg(feature = "llm")] enhancer: Option<&dyn crate::llm::validator::ConsolidationEnhancer>,
) -> Result<ConsolidationReport> {
    let mut report = ConsolidationReport::default();

    // Register C77: `RedbStore::archive_overwrite_count()` is a
    // process-lifetime counter, not a per-run one, so this run's own
    // contribution is the delta between a snapshot taken here (before any of
    // this run's `archive_item` calls, several lines below and in
    // `apply_plans`) and the value read again just before `report` is
    // returned.
    let archive_overwrites_before = store.archive_overwrite_count();

    // -------------------------------------------------------------------------
    // Corpus Snapshot: Load all live items ONCE and thread through all passes.
    //
    // This eliminates repeated full scans (list_all_keys + per-key get_item)
    // across Layers 1, 2, conflict scan, and decay loops.
    // -------------------------------------------------------------------------
    let all_keys = tokio::task::block_in_place(|| store.list_all_keys())?;
    let items_batch = tokio::task::block_in_place(|| store.get_items_batch(&all_keys))?;

    // Build the corpus snapshot: HashMap<key, MemoryItem>.
    //
    // Register C38 / spec-02 R5: items under the review-inbox topic
    // [`HOLD_TOPIC`] are NOT live knowledge, so they are excluded here, at
    // snapshot-build time — which is the single choke point every downstream
    // lane reads from. Excluding them here means hold items can never enter
    // the lint pass (C36 would re-flag them), either duplicate-merge lane,
    // the conflict scan (hold items would pair with each other, or with the
    // very items they describe), LLM validation, re-scoring, the decay/
    // archival pass or the type backfill. The inbox is read back through
    // `catalog` and `retrieve_by_tag` — NOT the search lanes: hold items are
    // written with `store.store_item`, so they carry no embedding, no fulltext
    // doc and no graph entry (spec-02 R5, opus re-review finding #5).
    //
    // Note: because this is a topic-wide exclusion, anything a user stores
    // under `amem-hold` by hand is also skipped by consolidation. That is the
    // intended reservation of the topic; it is deliberate, not accidental.
    let mut corpus: HashMap<String, MemoryItem> = HashMap::with_capacity(all_keys.len());
    for (key, item_opt) in all_keys.iter().zip(items_batch.iter()) {
        if let Some(item) = item_opt {
            if item.metadata.topic == HOLD_TOPIC {
                continue;
            }
            // spec-08 R12: a condensation is the terminal form of an evicted
            // body — never a consolidation input. Excluded at this same
            // choke point as HOLD_TOPIC so every downstream lane (lint,
            // merge lanes, conflict scan, re-scoring, type backfill, decay
            // archival) sees it skipped, not just the ones this spec
            // happened to touch directly.
            if crate::condense::is_condensation(item) {
                report.condensations_excluded += 1;
                continue;
            }
            corpus.insert(key.clone(), item.clone());
        }
    }

    // -------------------------------------------------------------------------
    // Step 0: Lint pass (read-only, detects quality issues).
    // -------------------------------------------------------------------------
    report.lint_issues = run_lint_pass(&corpus)?;

    // Precompute concepts for every item in the corpus (Layer 1 pass).
    // Concepts are extracted once per item, not O(n^2) times inside the pair loop.
    let mut concepts_by_key: HashMap<String, HashSet<String>> =
        HashMap::with_capacity(corpus.len());
    for (key, item) in &corpus {
        let concepts: HashSet<String> = extract_concepts(&item.content, &item.metadata.tags)
            .into_iter()
            .collect();
        concepts_by_key.insert(key.clone(), concepts);
    }

    // Precompute embeddings for Layer 2 (semantic cosine) pass, if available.
    // Embeddings are fetched once per item, not O(n^2) times inside the pair loop.
    #[cfg(feature = "fastembed-onnx")]
    let mut embeddings_by_key: HashMap<String, Option<Vec<f32>>> =
        HashMap::with_capacity(corpus.len());
    #[cfg(feature = "fastembed-onnx")]
    {
        for key in corpus.keys() {
            let emb = vector.get_embedding(key)?;
            embeddings_by_key.insert(key.clone(), emb);
        }
    }

    // Track which keys have been merged away in this pass (across all layers).
    let mut resolved = corpus.clone();

    // -------------------------------------------------------------------------
    // Step 1: Duplicate merge (lexical Jaccard as proxy for vector similarity).
    //
    // We use Jaccard similarity over extracted concepts as a proxy for the
    // `merge_similarity_threshold` since we have no embedder here. The default
    // threshold (0.95) means "nearly identical concepts". Callers may lower it.
    // -------------------------------------------------------------------------
    {
        // Group keys by topic — duplicates are most likely within the same topic.
        let mut topics_to_keys: HashMap<String, Vec<String>> = HashMap::new();
        for (key, item) in &resolved {
            topics_to_keys
                .entry(item.metadata.topic.clone())
                .or_default()
                .push(key.clone());
        }

        // Iterate over each topic's items and check all unordered pairs.
        for keys_in_topic in topics_to_keys.values() {
            // Collect indices of keys that haven't been merged away yet.
            let mut active_keys: Vec<&str> = keys_in_topic.iter().map(|k| k.as_str()).collect();
            let mut i = 0;
            while i < active_keys.len() {
                let mut j = i + 1;
                while j < active_keys.len() {
                    let key_a = active_keys[i];
                    let key_b = active_keys[j];

                    // Both must still be live (not merged away in this loop).
                    let item_a = match resolved.get(key_a) {
                        Some(v) => v,
                        None => {
                            j += 1;
                            continue;
                        }
                    };
                    let item_b = match resolved.get(key_b) {
                        Some(v) => v,
                        None => {
                            j += 1;
                            continue;
                        }
                    };

                    // Use precomputed concepts (extracted once per item above).
                    let concepts_a = match concepts_by_key.get(key_a) {
                        Some(c) => c,
                        None => {
                            j += 1;
                            continue;
                        }
                    };
                    let concepts_b = match concepts_by_key.get(key_b) {
                        Some(c) => c,
                        None => {
                            j += 1;
                            continue;
                        }
                    };

                    let intersection_size = concepts_a.intersection(concepts_b).count();
                    let union_size = concepts_a.union(concepts_b).count();
                    let jaccard = if union_size == 0 {
                        0.0_f64
                    } else {
                        intersection_size as f64 / union_size as f64
                    };

                    if jaccard >= opts.merge_similarity_threshold
                        && !crate::synthesis::is_citation_pair(item_a, item_b)
                    {
                        // Merge: winner is the higher-importance item.
                        let (winner_key, loser_key) =
                            if item_a.metadata.importance >= item_b.metadata.importance {
                                (key_a.to_string(), key_b.to_string())
                            } else {
                                (key_b.to_string(), key_a.to_string())
                            };

                        // Build the merged item before borrowing resolved again.
                        let winner = resolved[&winner_key].clone();
                        let loser = resolved[&loser_key].clone();

                        let mut merged_related = winner.metadata.related_topics.clone();
                        merged_related.extend(loser.metadata.related_topics.iter().cloned());
                        merged_related.sort();
                        merged_related.dedup();

                        let mut merged_tags = winner.metadata.tags.clone();
                        merged_tags.extend(loser.metadata.tags.iter().cloned());
                        merged_tags.sort();
                        merged_tags.dedup();

                        let merged_scope =
                            more_permissive_scope(&winner.metadata.scope, &loser.metadata.scope);
                        let merged_timestamp =
                            winner.metadata.timestamp.max(loser.metadata.timestamp);
                        let merged_importance =
                            winner.metadata.importance.max(loser.metadata.importance);

                        let merged_metadata = Metadata {
                            topic: winner.metadata.topic.clone(),
                            related_topics: merged_related,
                            tags: merged_tags,
                            scope: merged_scope,
                            timestamp: merged_timestamp,
                            importance: merged_importance,
                        };
                        let merged_item = MemoryItem {
                            key: winner.key.clone(),
                            content: winner.content.clone(),
                            metadata: merged_metadata,
                        };

                        // Persist the merged winner record (overwrites existing).
                        tokio::task::block_in_place(|| store.store_item(&merged_item))?;

                        // spec-05 R6 / C44: the loser leaves the store, so it
                        // must leave the graph too. Its content is still in
                        // `loser_item` here (archiving takes only a key).
                        if let Some(g) = graph
                            && !crate::telemetry::is_telemetry_key(&loser_key)
                        {
                            g.remove_item(&loser.content, &loser.metadata.tags);
                        }
                        // Soft-delete the loser.
                        tokio::task::block_in_place(|| store.archive_item(&loser_key))?;

                        // Remove loser from vector index.
                        vector.remove(&loser_key)?;

                        // Update resolved map.
                        resolved.insert(winner.key.clone(), merged_item);
                        resolved.remove(&loser_key);

                        report.duplicates_merged += 1;
                        report.memories_archived += 1;
                        // Register C71: `store_item` above has no embedder,
                        // so the winner's fulltext/vector/graph state still
                        // reflects its PRE-merge content and tags — same
                        // class as the C68 LLM-merge bug. Reuse
                        // `merged_keys`: `AgentMemory::consolidate` already
                        // re-indexes every key in it via `store_insight`.
                        report.merged_keys.push(winner.key.clone());

                        // Remove loser from active_keys for this topic.
                        active_keys.retain(|k| *k != loser_key.as_str());
                        // Do not advance j — next element slid into current j position.
                    } else {
                        // spec-07 R12: a pair that cleared the similarity gate but
                        // was skipped only because it is a synthesis/source
                        // citation pair is counted distinctly from an ordinary
                        // below-threshold pair, so the guard is visible.
                        if jaccard >= opts.merge_similarity_threshold {
                            report.synthesis_merge_guarded += 1;
                        }
                        j += 1;
                    }
                }
                i += 1;
            }
        }
    }

    // -------------------------------------------------------------------------
    // Step 1b: Layer 2 — Semantic cosine duplicate merge.
    //
    // For every pair of live items NOT already merged in Step 1, retrieve
    // their stored embeddings via `vector.get_embedding()` and compute
    // pairwise cosine similarity.  Pairs with cosine >= `cosine_merge_threshold`
    // are auto-merged (same merge logic as Layer 1).  Pairs with cosine in
    // `[cosine_llm_threshold, cosine_merge_threshold)` are collected as
    // ambiguous candidates for Layer 3 LLM validation.
    //
    // Guard: only runs when `fastembed-onnx` is compiled in, because the
    // embeddings stored in `HnswBackend::raw_embeddings` are populated by
    // real ONNX embed calls; mock embeddings in tests would produce spurious
    // merge decisions.
    // -------------------------------------------------------------------------
    #[cfg(feature = "fastembed-onnx")]
    let ambiguous_conflict_pairs: (Vec<(MemoryItem, MemoryItem)>, usize) = {
        use std::collections::BTreeSet;

        // Group by topic (same approach as Layer 1).
        let mut topics_to_keys_l2: HashMap<String, Vec<String>> = HashMap::new();
        for (key, item) in &resolved {
            topics_to_keys_l2
                .entry(item.metadata.topic.clone())
                .or_default()
                .push(key.clone());
        }

        // Track which keys have been merged away in this pass.
        let mut merged_away: BTreeSet<String> = BTreeSet::new();
        let mut ambiguous: Vec<(MemoryItem, MemoryItem)> = Vec::new();
        // Register C37: the cosine lane had no cap — pairwise cosine over a
        // growing store is O(n²) per scan and a ~355-pair candidate set once
        // starved the nightly pass (`llm_calls=301 vs candidates=26`). The
        // lexical lane has had MAX_CANDIDATES from the start; the cosine
        // lane now gets the same bound, with the overflow VISIBLE as
        // `conflict_candidates_overflow` instead of silent.
        let mut overflow: usize = 0;

        for keys_in_topic in topics_to_keys_l2.values() {
            let n = keys_in_topic.len();
            for i in 0..n {
                for j in (i + 1)..n {
                    let key_a = &keys_in_topic[i];
                    let key_b = &keys_in_topic[j];

                    // Skip if either was already merged away in this pass.
                    if merged_away.contains(key_a.as_str()) || merged_away.contains(key_b.as_str())
                    {
                        continue;
                    }

                    // Use precomputed embeddings (fetched once at the start).
                    let emb_a = match embeddings_by_key.get(key_a).and_then(|opt| opt.as_ref()) {
                        Some(e) => e,
                        None => continue,
                    };
                    let emb_b = match embeddings_by_key.get(key_b).and_then(|opt| opt.as_ref()) {
                        Some(e) => e,
                        None => continue,
                    };

                    if emb_a.len() != emb_b.len() {
                        continue;
                    }

                    let cos = cosine_similarity(emb_a, emb_b) as f64;

                    if cos >= opts.cosine_merge_threshold {
                        // Auto-merge (same logic as Layer 1).
                        let item_a = match resolved.get(key_a) {
                            Some(v) => v.clone(),
                            None => continue,
                        };
                        let item_b = match resolved.get(key_b) {
                            Some(v) => v.clone(),
                            None => continue,
                        };

                        // spec-07 R12: never merge a synthesis into its own
                        // source — that would union away its citations, or
                        // absorb/archive the source it rests on.
                        if crate::synthesis::is_citation_pair(&item_a, &item_b) {
                            report.synthesis_merge_guarded += 1;
                            continue;
                        }

                        // spec-03 (opus re-review #3): a pinned item must never
                        // LOSE a merge — `pinned` otherwise only guarded decay.
                        let (winner, loser) = if merge_winner_is_a(&item_a, &item_b) {
                            (item_a, item_b)
                        } else {
                            (item_b, item_a)
                        };
                        let loser_key = loser.key.clone();

                        let mut merged_related = winner.metadata.related_topics.clone();
                        merged_related.extend(loser.metadata.related_topics.iter().cloned());
                        merged_related.sort();
                        merged_related.dedup();

                        let mut merged_tags = winner.metadata.tags.clone();
                        merged_tags.extend(loser.metadata.tags.iter().cloned());
                        merged_tags.sort();
                        merged_tags.dedup();

                        let merged_scope =
                            more_permissive_scope(&winner.metadata.scope, &loser.metadata.scope);
                        let merged_timestamp =
                            winner.metadata.timestamp.max(loser.metadata.timestamp);
                        let merged_importance =
                            winner.metadata.importance.max(loser.metadata.importance);

                        let merged_metadata = Metadata {
                            topic: winner.metadata.topic.clone(),
                            related_topics: merged_related,
                            tags: merged_tags,
                            scope: merged_scope,
                            timestamp: merged_timestamp,
                            importance: merged_importance,
                        };
                        let merged_item = MemoryItem {
                            key: winner.key.clone(),
                            content: winner.content.clone(),
                            metadata: merged_metadata,
                        };

                        tokio::task::block_in_place(|| store.store_item(&merged_item))?;
                        // spec-05 R6 / C44: drop the loser from the graph before
                        // it is archived (content still available here).
                        if let Some(g) = graph
                            && !crate::telemetry::is_telemetry_key(&loser_key)
                        {
                            g.remove_item(&loser.content, &loser.metadata.tags);
                        }
                        tokio::task::block_in_place(|| store.archive_item(&loser_key))?;
                        vector.remove(&loser_key)?;

                        resolved.insert(winner.key.clone(), merged_item);
                        resolved.remove(&loser_key);
                        merged_away.insert(loser_key);

                        report.semantic_duplicates_merged += 1;
                        report.memories_archived += 1;
                        // Register C71: same fix as the Layer 1 lexical
                        // merge above — this `store_item` has no embedder
                        // either.
                        report.merged_keys.push(winner.key.clone());
                    } else if cos >= opts.cosine_llm_threshold {
                        // Ambiguous pair — queue for optional LLM validation,
                        // bounded by MAX_CANDIDATES like the lexical lane
                        // (register C37). Overflow is counted, never silent.
                        if ambiguous.len() < crate::conflict::MAX_CANDIDATES {
                            if let (Some(a), Some(b)) = (resolved.get(key_a), resolved.get(key_b)) {
                                ambiguous.push((a.clone(), b.clone()));
                            }
                        } else {
                            overflow += 1;
                        }
                    }
                }
            }
        }
        (ambiguous, overflow)
    };

    // When `fastembed-onnx` is absent, produce an empty candidates list so
    // the LLM enhancer call below compiles cleanly.
    #[cfg(not(feature = "fastembed-onnx"))]
    let ambiguous_conflict_pairs: Vec<(MemoryItem, MemoryItem)> = Vec::new();
    #[cfg(not(feature = "fastembed-onnx"))]
    let cosine_overflow: usize = 0;
    #[cfg(feature = "fastembed-onnx")]
    let (ambiguous_conflict_pairs, cosine_overflow) = ambiguous_conflict_pairs;
    report.conflict_candidates_overflow = cosine_overflow;

    // -------------------------------------------------------------------------
    // Step 2: Conflict detection — group live items by topic, scan pairs.
    //         Then optionally validate candidates with Layer 3 LLM enhancer.
    // -------------------------------------------------------------------------
    {
        // Use the corpus snapshot from earlier (no re-scan needed).
        let mut topics_to_items: HashMap<String, Vec<MemoryItem>> = HashMap::new();
        for item in resolved.values() {
            topics_to_items
                .entry(item.metadata.topic.clone())
                .or_default()
                .push(item.clone());
        }

        let detector = ConflictDetector;
        // Also collect lexical conflict candidate pairs for LLM validation.
        let mut lexical_conflict_candidates: Vec<(MemoryItem, MemoryItem)> = Vec::new();
        for items in topics_to_items.values() {
            let scan = detector.scan(items);
            report.conflicts_detected += scan.pairs.len();
            report.conflict_candidates_evaluated += scan.pairs.len();
            report.conflict_candidates_capped |= scan.capped;
            // Build candidate (MemoryItem, MemoryItem) pairs for potential LLM validation.
            for (key_a, key_b) in &scan.pairs {
                if let (Some(a), Some(b)) = (
                    items.iter().find(|x| &x.key == key_a),
                    items.iter().find(|x| &x.key == key_b),
                ) {
                    lexical_conflict_candidates.push((a.clone(), b.clone()));
                }
            }
        }

        // Merge lexical candidates with ambiguous cosine-similarity pairs for
        // LLM validation, deduplicating by (key_a, key_b) pair.
        let mut all_llm_candidates: Vec<(MemoryItem, MemoryItem)> = lexical_conflict_candidates;
        for pair in ambiguous_conflict_pairs {
            let already = all_llm_candidates
                .iter()
                .any(|(a, b)| a.key == pair.0.key && b.key == pair.1.key);
            if !already {
                all_llm_candidates.push(pair);
            }
        }

        // Layer 3: optional LLM validation.
        #[cfg(feature = "llm")]
        {
            // Build an items snapshot from the LLM candidate pairs so apply_plans
            // can look up content without additional store I/O.
            let items_snapshot: HashMap<String, MemoryItem> = all_llm_candidates
                .iter()
                .flat_map(|(a, b)| [(a.key.clone(), a.clone()), (b.key.clone(), b.clone())])
                .collect();

            if let Some(enh) = enhancer {
                let outcome = enh.validate_conflicts(&all_llm_candidates).await;
                report.conflicts_false_positive = outcome.false_positives;
                report.conflicts_validated = outcome.verdicts();
                report.validation_pairs_sent = outcome.pairs_sent;
                report.validation_call_failures = outcome.call_failures;
                report.validation_unparseable = outcome.unparseable;
                report.llm_calls_made = enh.calls_made();

                // Register C22: a candidate set the validator was asked to
                // judge, from which NOT ONE verdict came back, is a failure —
                // not a quiet night. Before this, the same state reported
                // `conflicts_validated=0` with HTTP 200 and cron exit 0.
                //
                // Deliberately NOT triggered by an empty candidate set: a
                // corpus with nothing to validate is a legitimate zero, and
                // that case is visible as `validation_pairs_sent = 0`.
                if outcome.is_total_failure() {
                    return Err(crate::error::Error::ValidationFailed {
                        pairs_sent: outcome.pairs_sent,
                        detail: outcome.detail(),
                    });
                }

                let plans = outcome.plans;

                // Step 2c: Apply auto-resolvable plans (sequential — single-writer).
                let apply_result = apply_plans(store, &plans, Some(enh), &items_snapshot).await;
                report.plans_merged = apply_result.merged;
                report.plans_archived = apply_result.archived;
                report.plans_tagged = apply_result.tagged_conflict;
                report.plans_unrecognized = apply_result.unrecognized;
                report.plans_not_auto_applicable = apply_result.not_auto_applicable;
                report.plans_merge_synthesis_failed = apply_result.merge_synthesis_failed;
                report.write_failures += apply_result.write_failures;
                report.synthesis_merge_guarded += apply_result.synthesis_merge_guarded;
                // `.extend`, not `=`: Layer 1/2 duplicate merges (register
                // C71) already pushed their own winner keys into
                // `report.merged_keys` earlier in this function, and an `=`
                // here would silently discard them.
                report.merged_keys.extend(apply_result.merged_keys);
                report.stale_tag_keys.extend(apply_result.stale_tag_keys);

                // Step 2c-bis: withholds inbox (register C38). Every plan the
                // allowlist REFUSED (destructive one-sided actions, or the
                // model itself said `auto_resolvable: false`) is persisted as
                // a review item under the `amem-hold` topic, tagged
                // `#conflict-hold`, so a human can find, review and act on it
                // with the normal retrieval surface — instead of the old
                // state where the decision was only a counter. Idempotent:
                // the key is derived from the pair, so a re-run overwrites
                // the same hold record rather than duplicating it.
                for plan in &plans {
                    let action = match normalize_action(&plan.recommended_action) {
                        Some(a) => a,
                        None => continue, // unrecognized → counted, not actionable
                    };
                    if plan.auto_resolvable && AUTO_APPLICABLE_ACTIONS.contains(&action) {
                        continue; // applied (or counted in the merge path)
                    }
                    let hold_key = format!(
                        "{HOLD_TOPIC}/{}",
                        fnv1a_hex(&order_independent_pair_key(&plan.key_a, &plan.key_b))
                    );
                    let content = format!(
                        "WITHHELD CONFLICT PLAN — human review required.\n\n\
                         pair: {} || {}\n\
                         action: {} (model auto_resolvable={})\n\
                         is_real_conflict: {}  type: {}  confidence: {:.2}\n\
                         explanation: {}\n\
                         resolution_options: {}\n\n\
                         Act by applying the action manually (archive_item / merge), \
                         or discard this item once handled.",
                        plan.key_a,
                        plan.key_b,
                        action,
                        plan.auto_resolvable,
                        plan.is_real_conflict,
                        plan.conflict_type,
                        plan.confidence,
                        plan.explanation,
                        plan.resolution_options
                            .iter()
                            .map(|o| format!("{} ({})", o.action, o.reasoning))
                            .collect::<Vec<_>>()
                            .join("; "),
                    );
                    let item = MemoryItem {
                        key: hold_key.clone(),
                        content,
                        metadata: Metadata {
                            topic: HOLD_TOPIC.to_string(),
                            related_topics: vec![],
                            // spec-02 R5: the `type:` tag keeps hold items
                            // out of C36's `missing_type` count, and BOTH
                            // `pair:` keys make the hold findable from
                            // either side of the conflict.
                            tags: vec![
                                "conflict-hold".to_string(),
                                "type:review".to_string(),
                                format!("pair:{}", plan.key_a),
                                format!("pair:{}", plan.key_b),
                            ],
                            scope: MemoryScope::Topic(HOLD_TOPIC.to_string()),
                            timestamp: Utc::now(),
                            importance: 0.7,
                        },
                    };
                    // Register C67: this used to be
                    // `if store.store_item(&item).is_ok() { plans_held_inbox += 1 }`
                    // — a failed write moved NO counter, which is the exact
                    // defect opus found while writing spec-07 and which this
                    // very counter was cited as a model of "nothing silently
                    // dropped". It is now counted like everything else.
                    // `map_err` renders the error as a `String` so the
                    // failure can be counted per-call instead of propagating.
                    match tokio::task::block_in_place(|| {
                        store.store_item(&item).map_err(|e| e.to_string())
                    }) {
                        Ok(()) => report.plans_held_inbox += 1,
                        Err(e) => {
                            report.write_failures += 1;
                            tracing::warn!(
                                key = %item.key, reason = %e,
                                "withheld-plan inbox write failed — the plan is \
                                 neither applied nor reviewable"
                            );
                        }
                    }
                }

                report.conflict_plans = plans;
            }
        }
    }

    // -------------------------------------------------------------------------
    // Step 2d: Importance re-scoring (opt-in via `opts.rescore_importance`).
    //
    // Raises — never lowers — the importance of live items whose concepts
    // recur across other live items. This pass makes ZERO LLM calls (N2):
    // it never receives, constructs, or calls the LLM enhancer; it is a
    // pure computation plus plain store writes. Store write errors fail
    // loudly (`?`), never silently.
    // -------------------------------------------------------------------------
    if opts.rescore_importance {
        let rescored = rescored_importances(&resolved, &concepts_by_key);
        persist_rescored(store, &mut resolved, rescored, &mut report)?;
    }

    // -------------------------------------------------------------------------
    // Step 2e: Type-inference backfill (opt-in via `opts.infer_types`).
    //
    // Research doc #2 S1 / register C36: the lint pass has re-flagged the
    // same ~750 `MissingType` issues every night because nothing ever
    // WRITES a type. This pass appends a conservatively inferred
    // `type:*` tag to untyped live items and re-stores them (TAG_INDEX
    // refreshed by `store_item`). ZERO LLM calls: pure rules over the
    // item's own key path + tags, conservative — undercounts, never
    // mislabels. Runs BEFORE the lint report is final only in the sense
    // that it changes subsequent passes; `lint_issues` for this run are
    // the ones computed at Step 0 (the pre-backfill snapshot), so the
    // next run is the one that shows the reduced count.
    // -------------------------------------------------------------------------
    if opts.infer_types {
        persist_inferred_types(store, &mut resolved, &mut report)?;
    }

    // -------------------------------------------------------------------------
    // Step 3: Decay-based archival.
    // -------------------------------------------------------------------------
    {
        // spec-06 R10: one batch usage read over the corpus, same input pair
        // (`search::decay_inputs`) the ranking site uses — R11 flushes
        // pending deltas before this function is even called, so a read
        // from the current commit window is visible here. Unlike the query
        // path (memory.rs, log-and-fall-back-to-None), a read error here
        // fails LOUDLY (`?`): a silent None fallback would archive an item
        // usage should have saved (see docs/ops/KNOWLEDGE-PRESERVATION.md).
        let resolved_keys: Vec<String> = resolved.keys().cloned().collect();

        let usage_batch = tokio::task::block_in_place(|| store.read_usage_batch(&resolved_keys))?;
        let usage_by_key: HashMap<&str, Option<&UsageRecord>> = resolved_keys
            .iter()
            .map(String::as_str)
            .zip(usage_batch.iter().map(Option::as_ref))
            .collect();
        let now = Utc::now();

        // F03f: bound how much of the live set decay may archive in one run.
        let decay_budget = if opts.max_decay_archive_fraction > 0.0 {
            ((resolved.len() as f64) * opts.max_decay_archive_fraction)
                .floor()
                .max(1.0) as usize
        } else {
            usize::MAX
        };
        let mut decay_archived = 0usize;

        // Use the corpus snapshot from earlier (no re-scan needed).
        for item in resolved.values() {
            // spec-03 part 2 R4: the half-life is per-kind (type: ladder), not
            // one global constant; untagged items still get opts.half_life_days.
            // spec-06 R10: the clock and half-life both fold in usage; unlike
            // ranking, archival applies NO query_decay_floor (only the
            // inputs are shared — see search::decay_inputs's doc comment).
            let usage_opt = usage_by_key.get(item.key.as_str()).copied().flatten();
            let (touched, h_eff) =
                crate::search::decay_inputs(item, usage_opt, opts.half_life_days, now);
            let decay_multiplier = temporal_decay_multiplier(touched, h_eff);
            let decayed_importance = item.metadata.importance as f64 * decay_multiplier;
            if decayed_importance < opts.decay_floor {
                // spec-03 part 1 R1/R3: a pinned item is spared archival. The
                // counter increments HERE — only for an item that WOULD have
                // been archived — not for every pinned item in the store.
                if item.metadata.tags.iter().any(|t| t == "pinned") {
                    report.memories_pinned_skipped += 1;
                    continue;
                }
                // spec-05 R6 / C44: an item archived by decay must leave the
                // graph too — `item` is in scope here, so this is free.
                if let Some(g) = graph
                    && !crate::telemetry::is_telemetry_key(&item.key)
                {
                    g.remove_item(&item.content, &item.metadata.tags);
                }
                if decay_archived >= decay_budget {
                    tracing::warn!(
                        budget = decay_budget,
                        fraction = opts.max_decay_archive_fraction,
                        archived = decay_archived,
                        "consolidate: decay archive cap reached — remaining eligible items are left live"
                    );
                    break;
                }
                tokio::task::block_in_place(|| store.archive_item(&item.key))?;
                // Remove from vector index (best-effort; ignore errors for missing entries).
                let _ = vector.remove(&item.key);
                report.memories_archived += 1;
                decay_archived += 1;
            }
        }
    }

    // -------------------------------------------------------------------------
    // Step 4: Grace-period eviction.
    //
    // spec-08 R10: this free function no longer sweeps. It has no embedder,
    // so it cannot build or write a condensation (`store_insight` requires
    // one) — hard deletion is only reachable through
    // `AgentMemory::run_eviction`, which condenses each body, proves the
    // condensation durable in both redb and the fulltext index, and only
    // then deletes. `AgentMemory::consolidate` calls it right after this
    // function returns, only when `opts.evict_archived` is set.
    // -------------------------------------------------------------------------

    // Step 5: Tombstone-triggered index rebuild.
    // If soft-deleted entries exceed 20% of live set, rebuild the index. F05b: the rebuild uses
    // the RAW stored vectors, and the journal opens BEFORE the snapshot is taken.
    vector.begin_rebuild();
    let raw_vectors = tokio::task::block_in_place(|| store.all_vectors())?;
    if let Ok(true) = vector.maybe_rebuild_from(&raw_vectors) {
        report.tombstone_rebuild_triggered = true;
    }

    // Step 6: Quantizer recalibration is handled by AgentMemory::consolidate,
    // not here (this free function has no access to the concrete backend type).
    report.quantizer_recalibrated = false;

    // Register C77: this run's share of the process-lifetime counter — see
    // `archive_overwrites_before` above. `AgentMemory::consolidate` does not
    // call `archive_item` itself after this function returns (eviction is a
    // hard delete, never another archive), so no further delta is needed.
    report.archive_overwrites = store.archive_overwrite_count() - archive_overwrites_before;

    Ok(report)
}

#[cfg(test)]
mod hold_key_tests {
    use super::{fnv1a_hex, order_independent_pair_key};

    /// spec-02 R4: the hold key is derived from the PAIR, not from the plan's
    /// arbitrary key order. `HashMap` iteration order decides whether a plan
    /// carries (a, b) or (b, a), so the key material must be
    /// order-independent — otherwise a re-run over the same conflict writes a
    /// SECOND hold item instead of overwriting the first, and the documented
    /// idempotency is fiction.
    #[test]
    fn hold_key_is_order_independent() {
        let ab = fnv1a_hex(&order_independent_pair_key("a", "b"));
        let ba = fnv1a_hex(&order_independent_pair_key("b", "a"));
        assert_eq!(
            ab, ba,
            "the pair (a,b) and (b,a) name the same hold item, so the digest              must be identical"
        );
        // The key shape the REST surface exposes: `amem-hold/<16 lowercase
        // hex chars>`.
        assert_eq!(ab.len(), 16, "16-hex digest, got {ab}");
        assert!(
            ab.chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "lowercase hex only, got {ab}"
        );
    }

    /// The NUL separator is load-bearing: without it, `("ab", "c")` and
    /// `("a", "bc")` would hash to the same key (`ab\0c` vs `a\0bc` — no,
    /// WITH the NUL they differ; without it `"abc"` == `"abc"`).
    #[test]
    fn pair_key_material_keeps_distinct_pairs_distinct() {
        assert_ne!(
            order_independent_pair_key("ab", "c"),
            order_independent_pair_key("a", "bc"),
            "the NUL separator must keep (ab, c) and (a, bc) apart"
        );
        // And identical inputs hash identically, obviously.
        assert_eq!(
            order_independent_pair_key("pooling-a", "pooling-b"),
            order_independent_pair_key("pooling-a", "pooling-b")
        );
    }
}

#[cfg(all(test, feature = "llm"))]
mod plan_action_tests {
    use super::*;

    /// The exact-token matcher dropped genuine plans whose answer was prose.
    /// Across 45,562 measured plans, 20 real `merge` answers arrived as
    /// `"merge — …"` and fell into the catch-all uncounted (register C23(a)).
    #[test]
    fn prose_answers_normalize_to_the_action_they_name() {
        assert_eq!(normalize_action("merge"), Some("merge"));
        assert_eq!(normalize_action("  MERGE  "), Some("merge"));
        // The measured production shapes.
        assert_eq!(
            normalize_action("merge — they describe the same work"),
            Some("merge")
        );
        assert_eq!(
            normalize_action("merge: because they overlap"),
            Some("merge")
        );
        assert_eq!(normalize_action("`keep_both`"), Some("keep_both"));
        assert_eq!(normalize_action("archive_a."), Some("archive_a"));
        assert_eq!(
            normalize_action("tag_conflict (both are true)"),
            Some("tag_conflict")
        );
    }

    /// Normalisation must not *invent* an action. A leading token that merely
    /// starts like one is not a match — otherwise the matcher would
    /// manufacture a decision the model never made.
    #[test]
    fn a_token_that_only_starts_like_an_action_does_not_match() {
        assert_eq!(normalize_action("merging the two items"), None);
        assert_eq!(normalize_action("archived"), None);
        assert_eq!(normalize_action("conservative"), None);
        assert_eq!(normalize_action(""), None);
        assert_eq!(normalize_action("   "), None);
    }

    /// Every action the prompt advertises as implemented must be either known
    /// (and therefore classified, applied or explicitly held) or reported as
    /// unrecognized. `mark_conditional` / `update_a` / `update_b` are named in
    /// the prompt but unimplemented: they must land in `unrecognized`, not be
    /// silently swallowed as they were before.
    #[test]
    fn unimplemented_prompt_actions_are_reported_not_swallowed() {
        for a in ["mark_conditional", "update_a", "update_b"] {
            assert_eq!(
                normalize_action(a),
                None,
                "{a} is advertised by the prompt but not implemented, so it must \
                 be reported as unrecognized rather than silently ignored"
            );
        }
    }

    /// The auto-application allowlist is the safety decision, and it must not
    /// drift silently: the destructive one-sided archives stay OUT even though
    /// the model marks them `auto_resolvable: true` (45,462 / 45,562 measured
    /// plans = the field carries no signal).
    #[test]
    fn destructive_actions_are_never_auto_applied() {
        for a in ["archive_a", "archive_b", "deprecate_a", "deprecate_b"] {
            assert!(
                !AUTO_APPLICABLE_ACTIONS.contains(&a),
                "{a} is destructive and must not be auto-applied on the \
                 model's own `auto_resolvable` claim"
            );
        }
        for a in ["keep_both", "tag_conflict", "merge"] {
            assert!(
                AUTO_APPLICABLE_ACTIONS.contains(&a),
                "{a} is non-destructive (merge is recoverable within the \
                 archive grace period) and should be applicable"
            );
        }
        // Nothing may be auto-applicable without being a known action.
        for a in AUTO_APPLICABLE_ACTIONS {
            assert!(
                KNOWN_ACTIONS.contains(a),
                "{a} is auto-applicable but not a known action"
            );
        }
    }
}

#[cfg(test)]
mod infer_type_tests {
    use super::infer_type;

    fn t(key: &str, tags: &[&str]) -> Option<String> {
        infer_type(key, &tags.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn tag_naming_a_type_wins() {
        // #spec is the dominant measured tag among untyped items.
        assert_eq!(
            t("claude-pi-delegation/spec-29", &["spec", "sdd"]),
            Some("spec".into())
        );
        // Plural tag is singularised.
        assert_eq!(t("x/notes", &["rules"]), Some("rule".into()));
    }

    #[test]
    fn key_path_segment_types() {
        // Second segment is the classifier in measured families.
        assert_eq!(
            t("amem/incident/bare-invocation-created-junk-store", &[]),
            Some("incident".into())
        );
        assert_eq!(
            t("workspace/specs/01-idle-time-condensation-v1", &[]),
            Some("spec".into())
        );
        assert_eq!(
            t("hermes/rules/ollama-cloud-per-model-limits", &[]),
            Some("rule".into())
        );
        assert_eq!(t("amem/fix/c32-think-was-nested", &[]), Some("fix".into()));
    }

    #[test]
    fn activity_ledger_keys() {
        assert_eq!(
            t(
                "workspace/activity/20260920/t<turn>/end-of-task",
                &["pidag"],
            ),
            Some("activity".into())
        );
    }

    #[test]
    fn untypeable_keys_stay_untyped() {
        // No type word anywhere in key or tags — must stay None.
        assert_eq!(t("turbovec/rust-vector-index", &["deepseek"]), None);
        // A first segment matching only when the key has depth is handled;
        // single-segment keys never infer.
        assert_eq!(t("just-a-key", &[]), None);
    }

    #[test]
    fn already_type_words_in_first_segment_with_depth() {
        // `ops/...` inside topic amem: first segment names the kind.
        // `ops` must stay `ops` — the retention ladder keys on it, and a blind
        // plural-strip produced `op`, which the ladder does not know, silently
        // dropping every typed amem/ops/... item to the default half-life
        // (opus re-review finding #1).
        assert_eq!(
            t("ops/llamacpp-laguna-pi-couple-live-2026-09-20", &[]),
            Some("ops".into())
        );
        // The real plurals still singularise.
        assert_eq!(t("specs/01-thing", &[]), Some("spec".into()));
        assert_eq!(t("rules/some-rule", &[]), Some("rule".into()));
    }

    // -----------------------------------------------------------------------
    // Register C67 — a failed write must move a counter.
    //
    // These are the tests that separate a control from a decoration. Asserting
    // `write_failures == 0` after a healthy run proves NOTHING: the counter
    // could be unreachable and the assertion would still pass. So each test
    // here ARMS a failure through the store's test-only hook and asserts the
    // failure is counted. Delete the counter and these fail; that is the point.
    // -----------------------------------------------------------------------

    // `HashMap` here is `std::collections::HashMap` via this module's top-level import.
    use crate::consolidate::HashMap;
    // `tag_conflict_pair` is gated behind `llm`; gate the import to match, or the lib TEST target
    // cannot compile under `--features entity-graph` alone (E0432). The tests that use it are
    // already gated the same way, so nothing is cfg'd away.
    #[cfg(feature = "llm")]
    use crate::consolidate::tag_conflict_pair;
    use crate::types::MemoryItem;

    /// Build a `MemoryItem` with throwaway metadata.
    fn item(key: &str, content: &str) -> MemoryItem {
        use crate::types::{MemoryScope, Metadata};
        MemoryItem {
            key: key.to_string(),
            content: content.to_string(),
            metadata: Metadata {
                topic: "test".to_string(),
                related_topics: vec![],
                tags: vec![],
                scope: MemoryScope::Global,
                timestamp: chrono::Utc::now(),
                importance: 0.5,
            },
        }
    }

    /// A `ConflictResolutionPlan` that the apply loop will actually act on.
    fn plan(action: &str, key_a: &str, key_b: &str) -> crate::types::ConflictResolutionPlan {
        crate::types::ConflictResolutionPlan {
            key_a: key_a.to_string(),
            key_b: key_b.to_string(),
            is_real_conflict: true,
            conflict_type: "contextual".to_string(),
            confidence: 0.9,
            explanation: "test".to_string(),
            resolution_options: vec![],
            recommended_action: action.to_string(),
            auto_resolvable: true,
        }
    }

    /// Register C67, the `tag_conflict` arm: when the tag write FAILS, the
    /// failure must land in `write_failures` AND the item must NOT be counted
    /// as tagged — the counter for "carries the tag now" cannot include an
    /// item whose write was lost.
    #[cfg(feature = "llm")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_conflict_tag_write_is_counted_not_swallowed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = crate::store::RedbStore::open(dir.path()).expect("open store");

        let a = item("t/a", "alpha content");
        let b = item("t/b", "beta content");
        tokio::task::block_in_place(|| store.store_item(&a)).expect("seed a");
        tokio::task::block_in_place(|| store.store_item(&b)).expect("seed b");

        let mut items = HashMap::new();
        items.insert(a.key.clone(), a.clone());
        items.insert(b.key.clone(), b.clone());

        let p = plan("tag_conflict", &a.key, &b.key);

        // Sanity: with a healthy store the write succeeds and nothing is lost.
        let (tagged, keys, failures) = tag_conflict_pair(&store, &p, &items).await;
        assert_eq!(failures, 0, "healthy store must not report failures");
        assert_eq!(tagged, 2, "both items should carry `conflict`");
        assert_eq!(keys.len(), 2, "both new tags need a re-index");

        // Now arm the failure: both writes must fail, and BOTH must be counted.
        store.fail_next_store_item_calls(2);
        let (tagged, keys, failures) = tag_conflict_pair(&store, &p, &items).await;
        assert_eq!(
            failures, 2,
            "a lost tag write must be counted — before C67 it moved no counter"
        );
        assert_eq!(
            tagged, 0,
            "an item whose write failed does NOT carry the tag, so it must not \
             be counted as tagged"
        );
        assert!(
            keys.is_empty(),
            "a failed write must not schedule a re-index — there is nothing \
             new to index"
        );
    }
}
