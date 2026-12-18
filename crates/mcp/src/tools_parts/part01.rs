// All fields and input structs are part of the planned MCP tool API (see
// PLAN.md's "MCP tools" section). They are declared now for API design
// completeness; implementations are `todo!()` pending Stage 6 (MCP layer).

use std::sync::Arc;

use rmcp::{
    ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{ServerCapabilities, ServerInfo},
    schemars, tool, tool_handler, tool_router,
};
use serde::{Deserialize, Serialize};

use agent_memory_core::MemoryService;

// ---------------------------------------------------------------------------
// Input/output schemas
// ---------------------------------------------------------------------------

/// Input for the `store_insight` tool.
///
/// Wire format (MCP JSON arguments object):
/// ```json
/// {
///   "key":       "my-insight-key",
///   "content":   "Process pooling gives 10x speedup in demo-repo.",
///   "topic":     "demo-repo-orchestration",
///   "tags":      ["performance", "process-pooling"],
///   "scope":     "topic",
///   "importance": 0.8,
///   "insight_type": "finding"
/// }
/// ```
///
/// `scope` is one of `"topic"`, `"global"`, or `"shared"`.
/// `tags`, `importance`, and `insight_type` are optional (defaults: `[]`, `0.5`, `None`).
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct StoreInsightInput {
    /// Unique identifier for this memory item (primary key).
    pub key: String,
    /// The insight text to store, embed, and index.
    pub content: String,
    /// Primary research topic this item belongs to.
    pub topic: String,
    /// Free-form tags for `retrieve_by_tag` queries.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Visibility scope: `"topic"`, `"global"`, or `"shared"`.
    #[serde(default = "default_scope")]
    pub scope: String,
    /// Importance score in `[0.0, 1.0]` — drives decay scheduling.
    #[serde(default = "default_importance")]
    pub importance: f32,
    /// Optional insight type classification (e.g., "finding", "paper", "benchmark").
    /// When present, automatically added as a `type:<value>` tag.
    #[serde(default)]
    pub insight_type: Option<String>,
}

fn default_scope() -> String {
    "topic".into()
}

fn default_importance() -> f32 {
    0.5
}

/// Input for the `search_memory` tool.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SearchMemoryInput {
    /// The natural-language query to embed + BM25-search.
    pub query: String,
    /// Restrict results to items visible to this topic (`Topic`, `Global`,
    /// `Shared` containing it). Pass `null` / omit to search all scopes.
    #[serde(default)]
    pub topic: Option<String>,
    /// Maximum number of results to return. Defaults to 10.
    #[serde(default = "default_k")]
    pub k: usize,
    /// Optional insight type filter (e.g., "finding", "paper", "benchmark").
    /// When present, only results with a matching `type:*` tag are returned.
    #[serde(default)]
    pub type_filter: Option<String>,
}

/// F04 (Opus full review 2026-12-16): a client-supplied count stays in 1..=200, the same bound the
/// REST routes enforce — an unbounded `k` feeds tantivy `TopDocs::with_limit(2*k)` and the HNSW ef.
fn bounded_count_err(what: &str, n: usize) -> Option<String> {
    if (1..=200).contains(&n) {
        None
    } else {
        Some(format!("{what} must be between 1 and 200, got {n}"))
    }
}

fn default_k() -> usize {
    10
}

/// Input for the `retrieve_by_tag` tool.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RetrieveByTagInput {
    /// Tag string to look up in the `TAG_INDEX` multimap.
    pub tag: String,
    /// Maximum number of items to return. Defaults to 20.
    #[serde(default = "default_limit")]
    pub limit: usize,
}

fn default_limit() -> usize {
    20
}

/// Input for the `catalog_memory` tool.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CatalogMemoryInput {
    /// Research topic to retrieve catalog for.
    pub topic: String,
}

/// Input for the `upsert_insight` tool.
///
/// Same shape as [`StoreInsightInput`] but semantics differ:
/// if the key already exists, content and tags are merged instead of overwritten.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct UpsertInsightInput {
    /// Unique identifier for this memory item (primary key).
    pub key: String,
    /// The insight text to store or merge.
    pub content: String,
    /// Primary research topic this item belongs to.
    pub topic: String,
    /// Free-form tags for `retrieve_by_tag` queries.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Visibility scope: `"topic"`, `"global"`, or `"shared"`.
    #[serde(default = "default_scope")]
    pub scope: String,
    /// Importance score in `[0.0, 1.0]` — drives decay scheduling.
    #[serde(default = "default_importance")]
    pub importance: f32,
    /// Optional insight type classification (e.g., "finding", "paper", "benchmark").
    /// When present, automatically added as a `type:<value>` tag.
    #[serde(default)]
    pub insight_type: Option<String>,
}

/// Input for the `consolidate_memory` tool.
///
/// All fields are optional; omitted fields take the defaults from
/// [`agent_memory_core::ConsolidateOptions`].
///
/// This is ALSO the REST request-body DTO for `POST /v1/memory/consolidate`
/// (`agent-memory-server` re-exports this type as `ConsolidateOptionsDto`),
/// and [`ConsolidateMemoryInput::into_core_options`] is the single shared
/// mapping both surfaces convert through (spec-01 Phase 2, R12). Adding a
/// field to `ConsolidateOptions` cannot land on one surface only: the
/// exhaustive struct literal in `into_core_options` stops compiling until
/// the field is added here, and this struct is the only input type either
/// surface uses.
#[derive(Debug, Clone, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ConsolidateMemoryInput {
    /// Half-life in days for importance decay (default `29.5`).
    #[serde(default)]
    pub half_life_days: Option<f64>,
    /// Decayed-importance floor below which an item is archived (default `0.05`).
    #[serde(default)]
    pub decay_floor: Option<f64>,
    /// Cap on the fraction of the live set the decay step may archive in one run
    /// (default `0.02`; `0.0` disables the cap — F03f, Opus full codebase review 2026-12-16).
    #[serde(default)]
    pub max_decay_archive_fraction: Option<f64>,
    /// Days an item remains in ARCHIVE before hard deletion (default `14.0`).
    #[serde(default)]
    pub archive_grace_days: Option<f64>,
    /// Cosine-similarity threshold for near-duplicate merging (default `0.95`).
    #[serde(default)]
    pub merge_similarity_threshold: Option<f64>,
    /// Whether to refit the HNSW quantization codebook (default `false`).
    #[serde(default)]
    pub recalibrate_quantizer: Option<bool>,
    /// Cosine-similarity threshold for Layer 2 semantic near-duplicate
    /// merging (default `0.92`).
    #[serde(default)]
    pub cosine_merge_threshold: Option<f64>,
    /// Cosine lower bound for Layer 3 LLM validation (default `0.75`).
    #[serde(default)]
    pub cosine_llm_threshold: Option<f64>,
    /// Include the LLM-free importance re-scoring pass in this run
    /// (default `false`).
    #[serde(default)]
    pub rescore_importance: Option<bool>,
    /// Include the LLM-free type-inference backfill pass in this run
    /// (default `false`): appends a conservatively inferred `type:*` tag
    /// to untyped live items (research #2 S1).
    #[serde(default)]
    pub infer_types: Option<bool>,
    /// Optional per-request LLM configuration override. When provided,
    /// overrides any `llm-config.json` loaded at startup for this run only.
    /// Gated on the `llm` feature (part of this crate's default feature
    /// set) — dropping it silently would re-create the P5 option-parity
    /// defect (spec-01 Phase 2, G10).
    #[cfg(feature = "llm")]
    #[serde(default)]
    pub llm_config: Option<LlmConfigInput>,
    /// When `true`, disables LLM Layer 3 for this single request only
    /// (default `false`). Gated on the `llm` feature like `llm_config`.
    #[cfg(feature = "llm")]
    #[serde(default)]
    pub disable_llm: Option<bool>,
    /// spec-07 (register C39 stage 6): run the memory-synthesis pass after
    /// consolidation (default `false`). Not gated on the `llm` feature: an
    /// enhancer is required at run time (`AgentMemory::consolidate` returns
    /// `InvalidConfig` without one), but the option itself is always
    /// advertised so the field cannot silently vanish if `llm` is disabled.
    #[serde(default)]
    pub synthesise: Option<bool>,
    /// spec-08: run the condense-then-evict sweep after consolidation
    /// (default `false`). The only switch that permits permanent deletion —
    /// omitting this field can never hard-delete anything, regardless of
    /// `archive_grace_days`.
    #[serde(default)]
    pub evict_archived: Option<bool>,
    /// DEF-052: total LLM calls allowed in this pass (absent = unbounded legacy).
    #[serde(default)]
    pub llm_max_calls: Option<usize>,
    /// DEF-052: wall-clock deadline in seconds from pass start (absent = none).
    #[serde(default)]
    pub llm_deadline_secs: Option<u64>,
}

/// Wire-format input for a per-request LLM configuration override,
/// mirroring `agent_memory_core::llm::LlmConfig` field-for-field (the core
/// type does not derive `schemars::JsonSchema`, which the MCP tool schemas
/// require). Shared by the MCP `consolidate_memory` tool and the REST
/// `POST /v1/memory/consolidate` body via [`ConsolidateMemoryInput`].
#[cfg(feature = "llm")]
#[derive(Debug, Clone, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct LlmConfigInput {
    /// Base URL of the Ollama-compatible server, e.g. `http://localhost:11434`.
    pub base_url: String,
    /// Model tag, e.g. `llama3` or `mistral`.
    pub model: String,
    /// Optional bearer token for cloud/authenticated endpoints.
    #[serde(default)]
    pub api_key: Option<String>,
    /// HTTP dialect: `"ollama"` (native `/api/generate`, the default) or
    /// `"openai"` (OpenAI-compatible `/v1/chat/completions`, as served by
    /// llama.cpp). Omitted means `"ollama"`.
    ///
    /// The wire type is the enum, so serde **rejects** an unknown value with a
    /// parse error rather than silently falling back — a typo must not quietly
    /// select the wrong dialect. `schemars(with = "String")` only affects the
    /// generated JSON Schema (the MCP tool advertises the allowed values); it
    /// does not loosen deserialization.
    #[serde(default)]
    #[schemars(with = "String")]
    pub api: Option<agent_memory_core::llm::LlmApi>,
    /// HTTP timeout per LLM call in seconds (default `60`).
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    /// Maximum retries on transient errors (default `3`).
    #[serde(default)]
    pub max_retries: Option<u32>,
    /// Maximum concurrent LLM calls in flight (default `2`).
    #[serde(default)]
    pub max_concurrent: Option<usize>,
    /// Max tokens generated per response, `num_predict` (default `512`).
    #[serde(default)]
    pub num_predict: Option<u32>,
    /// `Some(false)` disables chain-of-thought in the Ollama options block.
    #[serde(default)]
    pub think: Option<bool>,
}

#[cfg(feature = "llm")]
impl LlmConfigInput {
    /// Convert to the core [`agent_memory_core::llm::LlmConfig`], applying
    /// the same per-field fallbacks the REST DTO previously applied
    /// (`timeout_secs` 60, `max_retries` 3, `max_concurrent` 2,
    /// `num_predict` 512) so the wire contract is unchanged.
    pub fn into_core(self) -> agent_memory_core::llm::LlmConfig {
        agent_memory_core::llm::LlmConfig {
            base_url: self.base_url,
            model: self.model,
            api_key: self.api_key,
            // An omitted dialect means `ollama`, preserving the wire contract
            // for every caller that predates this field.
            api: self.api.unwrap_or_default(),
            timeout_secs: self.timeout_secs.unwrap_or(60),
            max_retries: self.max_retries.unwrap_or(3),
            max_concurrent: self.max_concurrent.unwrap_or(2),
            num_predict: self.num_predict.unwrap_or(512),
            think: self.think,
        }
    }
}

impl ConsolidateMemoryInput {
    /// The single shared mapping from the wire option set to
    /// [`agent_memory_core::ConsolidateOptions`] (spec-01 Phase 2, R12).
    ///
    /// Both the MCP `consolidate_memory` tool and the REST
    /// `POST /v1/memory/consolidate` handler convert through this function,
    /// so the two surfaces cannot drift: the struct literal below is
    /// exhaustive over `ConsolidateOptions`'s fields, so adding a field to
    /// the core options stops compiling until it is added to this shared
    /// input type — which both surfaces then accept at once. There is
    /// deliberately no `..default` catch-all spread here: a catch-all
    /// would let a new core option land on neither surface silently.
    /// Validate the request-level numeric options (Opus full review 2026-12-16, F01 step 5): a
    /// remotely supplied `decay_floor` close to 1 archives almost the whole store in one call, and
    /// a non-finite or negative `archive_grace_days` wipes ARCHIVE on the next eviction. Both
    /// surfaces (REST route and the MCP tool) call this before converting to core options.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(v) = self.decay_floor
            && (!v.is_finite() || !(0.0..1.0).contains(&v))
        {
            return Err(format!("decay_floor must be finite and in [0, 1), got {v}"));
        }
        if let Some(v) = self.archive_grace_days
            && (!v.is_finite() || v < 1.0)
        {
            return Err(format!(
                "archive_grace_days must be finite and >= 1, got {v}"
            ));
        }
        if let Some(v) = self.half_life_days
            && (!v.is_finite() || v <= 0.0)
        {
            return Err(format!("half_life_days must be finite and > 0, got {v}"));
        }
        if let Some(v) = self.max_decay_archive_fraction
            && (!v.is_finite() || !(0.0..=1.0).contains(&v))
        {
            return Err(format!(
                "max_decay_archive_fraction must be finite and in [0, 1], got {v}"
            ));
        }
        #[cfg(feature = "llm")]
        if let Some(cfg) = &self.llm_config
            && !(cfg.base_url.starts_with("http://") || cfg.base_url.starts_with("https://"))
        {
            return Err("llm_config.base_url must start with http:// or https://".into());
        }
        Ok(())
    }

    pub fn into_core_options(self) -> agent_memory_core::ConsolidateOptions {
        let d = agent_memory_core::ConsolidateOptions::default();
        #[cfg(feature = "llm")]
        let llm_config_override = self.llm_config.map(LlmConfigInput::into_core);
        agent_memory_core::ConsolidateOptions {
            half_life_days: self.half_life_days.unwrap_or(d.half_life_days),
            decay_floor: self.decay_floor.unwrap_or(d.decay_floor),
            max_decay_archive_fraction: self
                .max_decay_archive_fraction
                .unwrap_or(d.max_decay_archive_fraction),
            archive_grace_days: self.archive_grace_days.unwrap_or(d.archive_grace_days),
            merge_similarity_threshold: self
                .merge_similarity_threshold
                .unwrap_or(d.merge_similarity_threshold),
            recalibrate_quantizer: self
                .recalibrate_quantizer
                .unwrap_or(d.recalibrate_quantizer),
            cosine_merge_threshold: self
                .cosine_merge_threshold
                .unwrap_or(d.cosine_merge_threshold),
            cosine_llm_threshold: self.cosine_llm_threshold.unwrap_or(d.cosine_llm_threshold),
            rescore_importance: self.rescore_importance.unwrap_or(d.rescore_importance),
            infer_types: self.infer_types.unwrap_or(d.infer_types),
            synthesise: self.synthesise.unwrap_or(d.synthesise),
            #[cfg(feature = "llm")]
            llm_config: llm_config_override,
            #[cfg(feature = "llm")]
            disable_llm: self.disable_llm.unwrap_or(false),
            evict_archived: self.evict_archived.unwrap_or(d.evict_archived),
            llm_max_calls: self.llm_max_calls.or(d.llm_max_calls),
            llm_deadline_secs: self.llm_deadline_secs.or(d.llm_deadline_secs),
        }
    }
}

// ---------------------------------------------------------------------------
// Server struct
// ---------------------------------------------------------------------------

/// `rmcp` server handler exposing `agent-memory-core`'s five MCP tools.
///
/// Holds `Arc<dyn MemoryService>` — never the concrete `AgentMemory` type —
/// following the same seam discipline as `VectorBackend` and `Embedder` in
/// `agent-memory-core`. This allows tests to inject any mock implementing
/// `MemoryService` without requiring a real `redb` database or HNSW index.
///
/// Constructed once in `main.rs` and cloned per session by
/// `StreamableHttpService`'s service factory closure.
/// Input for the `graph_lane` tool (spec-24's retrieval lane).
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphLaneInput {
    /// The query whose relations/entities the graph should resolve.
    pub query: String,
    /// Maximum number of items to return (default 5).
    #[serde(default)]
    pub k: Option<usize>,
    /// Comma-separated item keys the caller ALREADY has; the lane filters these
    /// out so the caller receives only the graph's incremental items.
    #[serde(default)]
    pub exclude_keys: Option<String>,
    /// spec-26: number of hops to traverse (default
    /// `agent_memory_core::graph_retrieval::DEFAULT_HOPS`). `hops` > 1 is
    /// opt-in and unmeasured-by-default; out of range (not `1..=3`) is an
    /// input error, not a fail-open empty lane.
    #[serde(default)]
    pub hops: Option<u8>,
    /// spec-27: also match relations by their own text and surface the items
    /// they cite (default
    /// `agent_memory_core::graph_retrieval::DEFAULT_RELATION_TARGETS`).
    #[serde(default)]
    pub relations: Option<bool>,
}

// ---------------------------------------------------------------------------
// NEED-015 (Opus full-codebase review 2026-12-16): inputs for the tools that mirror the REST
// endpoints which had no MCP tool — get/delete item, related, graph-context, graph navigation
// (node/path/topics/stats) and the code-index surface (files/facts/purge).
// ---------------------------------------------------------------------------

/// Input for the `get_item` tool (mirrors `GET /v1/memory/:topic/items/*key`; the topic segment
/// is accepted for symmetry and ignored — keys are globally unique).
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GetItemInput {
    pub key: String,
    #[serde(default)]
    pub topic: Option<String>,
}
