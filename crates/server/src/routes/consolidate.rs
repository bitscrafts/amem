//! `POST /v1/memory/consolidate` — trigger a consolidation pass.

use axum::Json;
use axum::extract::State;
use serde::Serialize;

use crate::error::ApiError;
use crate::state::AppState;

/// Request body for `POST /v1/memory/consolidate` — the shared option
/// mapping (spec-01 Phase 2, R12).
///
/// Since Phase 2 this is a re-export of the MCP `consolidate_memory` tool's
/// input type, not a hand-rolled copy: both surfaces convert to
/// `agent_memory_core::ConsolidateOptions` through the single
/// `ConsolidateMemoryInput::into_core_options` mapping, so adding a field
/// to `ConsolidateOptions` cannot land on one surface only (it breaks the
/// exhaustive conversion until the shared input type gains the field, which
/// both surfaces then accept at once). The wire contract is unchanged:
/// every field optional, falling back to
/// `ConsolidateOptions::default()`'s value when omitted.
pub use agent_memory_mcp::tools::ConsolidateMemoryInput as ConsolidateOptionsDto;

/// Response body DTO mirroring `agent_memory_core::ConsolidationReport`
/// field-for-field, including the new Layer 2 / Layer 3 fields.
#[derive(Debug, Clone, Serialize)]
pub struct ConsolidationReportDto {
    /// Layer 1 (Jaccard) near-duplicate merges.
    pub duplicates_merged: usize,
    /// Layer 2 (cosine) semantic near-duplicate merges.
    pub semantic_duplicates_merged: usize,
    /// Lexical conflicts detected.
    pub conflicts_detected: usize,
    /// Conflicts judged false-positive by LLM (Layer 3).
    pub conflicts_false_positive: usize,
    /// Conflicts for which an LLM resolution plan was produced.
    pub conflicts_validated: usize,
    /// Candidate pairs submitted to the Layer 3 LLM validator this run
    /// (register C22). Zero means nothing to validate — a quiet night.
    pub validation_pairs_sent: usize,
    /// Pairs whose LLM call failed outright (register C22).
    pub validation_call_failures: usize,
    /// Pairs whose LLM response was unparseable (registers C22/C31).
    pub validation_unparseable: usize,
    /// Resolution plans from LLM validation.
    pub conflict_plans: Vec<agent_memory_core::ConflictResolutionPlan>,
    /// Total Ollama API calls made during this run.
    pub llm_calls_made: usize,
    /// DEF-052: LLM-eligible steps skipped by the call budget or the deadline.
    pub llm_budget_skipped: usize,
    /// DEF-052: true when the wall-clock deadline stopped at least one LLM call.
    pub llm_deadline_hit: bool,
    /// spec-39: telemetry items skipped by the pair lanes (lexical, cosine, conflict grouping).
    pub pair_lanes_skipped_telemetry: usize,
    /// spec-39: elapsed seconds per executed step.
    pub step_elapsed_s: std::collections::BTreeMap<String, f64>,
    /// spec-39: wall time of the whole pass in seconds.
    pub total_elapsed_s: f64,
    /// spec-39: true when the pass stopped early on cancellation.
    pub cancelled: bool,
    /// Items archived (soft-deleted) this run.
    pub memories_archived: usize,
    pub memories_pinned_skipped: usize,
    /// Items hard-deleted from ARCHIVE this run.
    pub memories_hard_deleted: usize,
    /// Whether the quantization codebook was refit.
    pub quantizer_recalibrated: bool,
    /// Vector indexes rebuilt because tombstones exceeded the threshold.
    pub tombstone_rebuild_triggered: bool,
    /// Number of conflict pairs where a "merge" plan was executed.
    pub plans_merged: usize,
    /// Number of items archived as a direct result of applying plans.
    pub plans_archived: usize,
    /// Number of items tagged `#conflict` due to a `tag_conflict` plan.
    pub plans_tagged: usize,
    /// Plans whose action was unrecognisable even after normalising prose
    /// answers (register C23).
    pub plans_unrecognized: usize,
    /// Plans withheld from automatic application — destructive actions, or
    /// ones the model itself marked `auto_resolvable: false` (C23).
    pub plans_not_auto_applicable: usize,
    /// `merge` plans that reached synthesis but produced no usable merged
    /// content. Previously an entirely silent path (C23).
    pub plans_merge_synthesis_failed: usize,
    /// Withheld plans persisted to the review inbox (topic `amem-hold`,
    /// tag `#conflict-hold`) this run — the human-review surface for the
    /// destructive actions the allowlist refuses to auto-apply (C38).
    pub plans_held_inbox: usize,
    /// Read-only lint pass results (orphans, stale high-importance,
    /// missing type classification).
    pub lint_issues: Vec<agent_memory_core::types::LintIssue>,
    /// Lexical-conflict candidate pairs evaluated this run (post-gate).
    pub conflict_candidates_evaluated: usize,
    /// Whether any conflict scan stopped at the candidate cap.
    pub conflict_candidates_capped: bool,
    /// Ambiguous cosine-lane pairs that exceeded the candidate cap and were
    /// NOT validated this run (register C37). Zero when the lane stayed
    /// within `MAX_CANDIDATES` — nonzero means more candidates existed than
    /// were evaluated; combine with `conflict_candidates_capped`.
    pub conflict_candidates_overflow: usize,
    /// Items whose importance was raised by the re-scoring pass (zero
    /// unless `rescore_importance` was requested).
    pub memories_rescored: usize,
    /// Items that had an inferred `type:*` tag appended by the
    /// type-inference backfill pass (zero unless `infer_types` was
    /// requested; research #2 S1 / register C36).
    pub memories_typed: usize,
    /// spec-07 (register C39 stage 6): full counters from the memory-
    /// synthesis pass, all-zero unless `synthesise` was requested.
    pub synthesis: agent_memory_core::synthesis::SynthesisReport,
    /// Candidate merge pairs skipped because they were a synthesis/source
    /// citation pair (spec-07 R12).
    pub synthesis_merge_guarded: usize,
    /// Canonical keys rewritten by a successful LLM `merge` plan this run
    /// (register C68: `apply_merge` has no embedder and cannot re-index
    /// them itself, so `AgentMemory::consolidate` does it afterwards).
    pub merged_keys: Vec<String>,
    /// Number of `merged_keys` successfully re-indexed (vector + fulltext +
    /// graph).
    pub merges_reindexed: usize,
    /// Number of `merged_keys` whose re-index attempt failed (never
    /// swallowed — also logged via `tracing::warn!`).
    pub merges_reindex_failed: usize,
    /// Keys whose tag set changed via a tag-only rewrite (register C71:
    /// conflict tagging or the type-inference backfill). Separate from
    /// `merged_keys` because a retag is not a merge — folding it there would
    /// make `merges_reindexed` lie about how many merges happened.
    pub stale_tag_keys: Vec<String>,
    /// Number of `stale_tag_keys` successfully re-indexed.
    pub stale_tag_reindexed: usize,
    /// Number of `stale_tag_keys` whose re-index attempt failed (never
    /// swallowed — also logged via `tracing::warn!`).
    pub stale_tag_reindex_failed: usize,
    /// Register C67: consolidation writes that were attempted and LOST.
    /// Non-zero means the run did not do everything it reported attempting.
    pub write_failures: usize,
    /// spec-08 Part B (R13): full counters from the eviction pass
    /// (`AgentMemory::run_eviction`), all-zero unless `evict_archived` was
    /// requested (default `false` — the sweep stays off in production).
    #[serde(default)]
    pub eviction: agent_memory_core::condense::EvictionReport,
    /// spec-08 Part B (R13): items skipped in the snapshot/synthesis passes
    /// because they are condensations (R12).
    #[serde(default)]
    pub condensations_excluded: usize,
    /// Register C77: number of THIS run's `archive_item` calls that replaced
    /// a body already sitting in `ARCHIVE` for the same key (archive ->
    /// restore -> archive). A raw per-run count, not a running sum or a
    /// rate, and never folded into `memories_archived` — it represents a
    /// would-be data loss the run caused, not work it performed.
    #[serde(default)]
    pub archive_overwrites: usize,
    /// DEF-032e: snapshot rewrites refused by the timestamp CAS.
    #[serde(default)]
    pub skipped_stale_snapshot: usize,
}

impl From<agent_memory_core::ConsolidationReport> for ConsolidationReportDto {
    fn from(report: agent_memory_core::ConsolidationReport) -> Self {
        Self {
            duplicates_merged: report.duplicates_merged,
            semantic_duplicates_merged: report.semantic_duplicates_merged,
            conflicts_detected: report.conflicts_detected,
            conflicts_false_positive: report.conflicts_false_positive,
            conflicts_validated: report.conflicts_validated,
            validation_pairs_sent: report.validation_pairs_sent,
            validation_call_failures: report.validation_call_failures,
            validation_unparseable: report.validation_unparseable,
            conflict_plans: report.conflict_plans,
            llm_calls_made: report.llm_calls_made,
            llm_budget_skipped: report.llm_budget_skipped,
            llm_deadline_hit: report.llm_deadline_hit,
            pair_lanes_skipped_telemetry: report.pair_lanes_skipped_telemetry,
            step_elapsed_s: report.step_elapsed_s,
            total_elapsed_s: report.total_elapsed_s,
            cancelled: report.cancelled,
            memories_archived: report.memories_archived,
            memories_hard_deleted: report.memories_hard_deleted,
            memories_pinned_skipped: report.memories_pinned_skipped,
            quantizer_recalibrated: report.quantizer_recalibrated,
            tombstone_rebuild_triggered: report.tombstone_rebuild_triggered,
            plans_merged: report.plans_merged,
            plans_archived: report.plans_archived,
            plans_tagged: report.plans_tagged,
            plans_unrecognized: report.plans_unrecognized,
            plans_not_auto_applicable: report.plans_not_auto_applicable,
            plans_merge_synthesis_failed: report.plans_merge_synthesis_failed,
            plans_held_inbox: report.plans_held_inbox,
            lint_issues: report.lint_issues,
            conflict_candidates_evaluated: report.conflict_candidates_evaluated,
            conflict_candidates_capped: report.conflict_candidates_capped,
            conflict_candidates_overflow: report.conflict_candidates_overflow,
            memories_rescored: report.memories_rescored,
            memories_typed: report.memories_typed,
            synthesis: report.synthesis,
            synthesis_merge_guarded: report.synthesis_merge_guarded,
            merged_keys: report.merged_keys,
            merges_reindexed: report.merges_reindexed,
            merges_reindex_failed: report.merges_reindex_failed,
            stale_tag_keys: report.stale_tag_keys,
            stale_tag_reindexed: report.stale_tag_reindexed,
            stale_tag_reindex_failed: report.stale_tag_reindex_failed,
            write_failures: report.write_failures,
            eviction: report.eviction,
            condensations_excluded: report.condensations_excluded,
            archive_overwrites: report.archive_overwrites,
            skipped_stale_snapshot: report.skipped_stale_snapshot,
        }
    }
}

/// spec-39 R3: dropping this guard unfinished means the client disconnected mid-pass; the pass is
/// asked to stop at the next step boundary and the step reached is logged.
#[derive(Default)]
struct PassGuard {
    finished: bool,
}

impl Drop for PassGuard {
    fn drop(&mut self) {
        if !self.finished {
            let step = agent_memory_core::consolidate::current_consolidate_step();
            agent_memory_core::consolidate::cancel_consolidate_pass();
            tracing::info!("consolidate: client dropped at step={step}");
        }
    }
}

/// Handler for `POST /v1/memory/consolidate`.
///
/// `opts` is optional in the request body (a missing/`null` JSON body
/// means "use every default"); when a field within a present body is
/// itself omitted, that individual field falls back to
/// `agent_memory_core::ConsolidateOptions::default()`'s value.
pub async fn trigger_consolidate(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(opts): Json<Option<ConsolidateOptionsDto>>,
) -> Result<Json<ConsolidationReportDto>, ApiError> {
    // Audit (2026-12-16): the store lost ~1 200 items between 05:30 and 11:39 with no journal line, and
    // this route is the only API path that can archive/evict. Every call is now logged with the caller's
    // user-agent and what it did, so the next time the count drops the journal names the call.
    let ua = headers
        .get(axum::http::header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("-")
        .to_string();
    let dto = opts.unwrap_or_default();
    if let Err(msg) = dto.validate() {
        return Err(ApiError::BadRequest(format!(
            "invalid consolidate options: {msg}"
        )));
    }
    // Audit (F16a, Opus full review 2026-12-16): never log the whole `ConsolidateOptions` — it
    // carries `llm_config.api_key`; log the numeric switches and whether an LLM override came.
    tracing::info!(
        user_agent = %ua,
        decay_floor = ?dto.decay_floor,
        archive_grace_days = ?dto.archive_grace_days,
        rescore_importance = dto.rescore_importance,
        infer_types = dto.infer_types,
        synthesise = dto.synthesise,
        llm_config_in_request = dto.llm_config.is_some(),
        "consolidate: request received (audit)"
    );
    // Convert through the shared mapping (spec-01 Phase 2, R12) — the same
    // `into_core_options` the MCP `consolidate_memory` tool uses.
    let core_opts = dto.into_core_options();
    // spec-39 R3: a dropped client requests cancellation and leaves a log line naming the step.
    let mut pass_guard = PassGuard::default();
    let report = match state.memory.consolidate(core_opts).await {
        Ok(r) => {
            pass_guard.finished = true;
            r
        }
        Err(e) => {
            pass_guard.finished = true;
            tracing::error!("consolidate: pass error: {e}");
            return Err(e.into());
        }
    };
    tracing::info!(
        user_agent = %ua,
        archived = report.memories_archived,
        merged = report.duplicates_merged,
        semantic_merged = report.semantic_duplicates_merged,
        llm_calls = report.llm_calls_made,
        "consolidate: done (audit)"
    );
    Ok(Json(report.into()))
}
