//! `POST /v1/memory/consolidate` — trigger a consolidation pass.

use axum::extract::State;
use axum::Json;
use serde::{Deserialize, Serialize};

use crate::error::ApiError;
use crate::state::AppState;

/// Request body DTO mirroring `agent_memory_core::ConsolidateOptions`
/// field-for-field.
///
/// `ConsolidateOptions` itself does not derive `Deserialize` (see
/// `agent-memory-core/src/consolidate.rs`), so this crate owns its own
/// wire representation — every field optional, falling back to
/// `ConsolidateOptions::default()`'s value when omitted — and converts to
/// the core type at the handler boundary.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ConsolidateOptionsDto {
    /// See `agent_memory_core::ConsolidateOptions::half_life_days`
    /// (default `29.5`).
    pub half_life_days: Option<f64>,
    /// See `agent_memory_core::ConsolidateOptions::decay_floor` (default
    /// `0.05`).
    pub decay_floor: Option<f64>,
    /// See `agent_memory_core::ConsolidateOptions::archive_grace_days`
    /// (default `14.0`).
    pub archive_grace_days: Option<f64>,
    /// See
    /// `agent_memory_core::ConsolidateOptions::merge_similarity_threshold`
    /// (default `0.95`).
    pub merge_similarity_threshold: Option<f64>,
    /// See `agent_memory_core::ConsolidateOptions::recalibrate_quantizer`
    /// (default `false`).
    pub recalibrate_quantizer: Option<bool>,
    /// See `agent_memory_core::ConsolidateOptions::cosine_merge_threshold`
    /// (default `0.92`).
    pub cosine_merge_threshold: Option<f64>,
    /// See `agent_memory_core::ConsolidateOptions::cosine_llm_threshold`
    /// (default `0.75`).
    pub cosine_llm_threshold: Option<f64>,
    /// Optional per-request LLM config override.  When provided, overrides
    /// any `llm-config.json` loaded at server startup for this run only.
    pub llm_config: Option<LlmConfigDto>,
    /// When `true`, disables LLM Layer 3 for this single request only —
    /// regardless of any `llm-config.json` or inline `llm_config` field.
    /// Useful for running a fast decay/duplicate-merge pass without LLM
    /// call latency.  Default `false` when absent.
    pub disable_llm: Option<bool>,
    /// See
    /// `agent_memory_core::ConsolidateOptions::rescore_importance`
    /// (default `false`).  When `true`, the run includes the LLM-free
    /// importance re-scoring pass.
    pub rescore_importance: Option<bool>,
}

/// Wire-format DTO for an LLM configuration override in a consolidation
/// request.  Maps 1:1 onto `agent_memory_core::llm::LlmConfig`.
#[derive(Debug, Clone, Deserialize)]
pub struct LlmConfigDto {
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
    pub timeout_secs: Option<u64>,
    pub max_retries: Option<u32>,
    pub max_concurrent: Option<usize>,
    pub num_predict: Option<u32>,
    pub think: Option<bool>,
}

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
    /// Resolution plans from LLM validation.
    pub conflict_plans: Vec<agent_memory_core::ConflictResolutionPlan>,
    /// Total Ollama API calls made during this run.
    pub llm_calls_made: usize,
    /// Items archived (soft-deleted) this run.
    pub memories_archived: usize,
    /// Items hard-deleted from ARCHIVE this run.
    pub memories_hard_deleted: usize,
    /// Whether the quantization codebook was refit.
    pub quantizer_recalibrated: bool,
    /// Number of conflict pairs where a "merge" plan was executed.
    pub plans_merged: usize,
    /// Number of items archived as a direct result of applying plans.
    pub plans_archived: usize,
    /// Number of items tagged `#conflict` due to a `tag_conflict` plan.
    pub plans_tagged: usize,
    /// Read-only lint pass results (orphans, stale high-importance,
    /// missing type classification).
    pub lint_issues: Vec<agent_memory_core::types::LintIssue>,
    /// Lexical-conflict candidate pairs evaluated this run (post-gate).
    pub conflict_candidates_evaluated: usize,
    /// Whether any conflict scan stopped at the candidate cap.
    pub conflict_candidates_capped: bool,
    /// Items whose importance was raised by the re-scoring pass (zero
    /// unless `rescore_importance` was requested).
    pub memories_rescored: usize,
}

impl From<agent_memory_core::ConsolidationReport> for ConsolidationReportDto {
    fn from(report: agent_memory_core::ConsolidationReport) -> Self {
        Self {
            duplicates_merged: report.duplicates_merged,
            semantic_duplicates_merged: report.semantic_duplicates_merged,
            conflicts_detected: report.conflicts_detected,
            conflicts_false_positive: report.conflicts_false_positive,
            conflicts_validated: report.conflicts_validated,
            conflict_plans: report.conflict_plans,
            llm_calls_made: report.llm_calls_made,
            memories_archived: report.memories_archived,
            memories_hard_deleted: report.memories_hard_deleted,
            quantizer_recalibrated: report.quantizer_recalibrated,
            plans_merged: report.plans_merged,
            plans_archived: report.plans_archived,
            plans_tagged: report.plans_tagged,
            lint_issues: report.lint_issues,
            conflict_candidates_evaluated: report.conflict_candidates_evaluated,
            conflict_candidates_capped: report.conflict_candidates_capped,
            memories_rescored: report.memories_rescored,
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
    Json(opts): Json<Option<ConsolidateOptionsDto>>,
) -> Result<Json<ConsolidationReportDto>, ApiError> {
    let defaults = agent_memory_core::ConsolidateOptions::default();
    let dto = opts.unwrap_or_default();

    // Build the optional LLM config from the per-request override DTO.
    let llm_config_override: Option<agent_memory_core::llm::LlmConfig> =
        dto.llm_config.map(|d| agent_memory_core::llm::LlmConfig {
            base_url: d.base_url,
            model: d.model,
            api_key: d.api_key,
            timeout_secs: d.timeout_secs.unwrap_or(60),
            max_retries: d.max_retries.unwrap_or(3),
            max_concurrent: d.max_concurrent.unwrap_or(2),
            num_predict: d.num_predict.unwrap_or(512),
            think: d.think,
        });

    let core_opts = agent_memory_core::ConsolidateOptions {
        half_life_days: dto.half_life_days.unwrap_or(defaults.half_life_days),
        decay_floor: dto.decay_floor.unwrap_or(defaults.decay_floor),
        archive_grace_days: dto.archive_grace_days.unwrap_or(defaults.archive_grace_days),
        merge_similarity_threshold: dto
            .merge_similarity_threshold
            .unwrap_or(defaults.merge_similarity_threshold),
        recalibrate_quantizer: dto
            .recalibrate_quantizer
            .unwrap_or(defaults.recalibrate_quantizer),
        cosine_merge_threshold: dto
            .cosine_merge_threshold
            .unwrap_or(defaults.cosine_merge_threshold),
        cosine_llm_threshold: dto
            .cosine_llm_threshold
            .unwrap_or(defaults.cosine_llm_threshold),
        rescore_importance: dto
            .rescore_importance
            .unwrap_or(defaults.rescore_importance),
        llm_config: llm_config_override,
        disable_llm: dto.disable_llm.unwrap_or(false),
    };
    let report = state.memory.consolidate(core_opts).await?;
    Ok(Json(report.into()))
}
