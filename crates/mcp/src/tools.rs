//! MCP tool definitions for `agent-memory-mcp`.
//!
//! Defines [`AgentMemoryTools`] — the `rmcp` [`ServerHandler`] that exposes
//! seven tools from `agent-memory-core::AgentMemory` to MCP clients:
//!
//! | Tool name | Description |
//! |---|---|
//! | `store_insight` | Persist a new memory item (key, content, tags, scope, importance, insight_type) |
//! | `search_memory` | Hybrid RRF semantic+BM25 search scoped to a topic, optionally filtered by type |
//! | `retrieve_by_tag` | List memory items matching a tag |
//! | `catalog_memory` | Retrieve compact catalog (key, title, type, tags, importance) for a topic |
//! | `upsert_insight` | Insert or enrich a memory item; if key exists, merge content/tags |
//! | `consolidate_memory` | Trigger a decay/merge/eviction consolidation pass |
//! | `health_check` | Liveness probe — always responds `ok` regardless of subsystem state |
//!
//! The `rmcp` macros (`#[tool_router]`, `#[tool]`, `#[tool_handler]`) are
//! used for clean, declarative tool registration (same pattern shown in
//! `rmcp`'s own integration tests in the registry source). Tool bodies are
//! `todo!()` because the `agent-memory-core` subsystems they delegate to are
//! themselves skeleton-only; shapes and doc comments describe the intended
//! implementation per `PLAN.md`'s "MCP tools" section.
//!
//! **Auth**: `AgentMemoryTools` holds `bearer_token: Option<String>`. Per
//! `PLAN.md`, the MCP transport layer (axum + rmcp) does not do bearer-token
//! auth natively; each non-trivial tool should extract the
//! `Authorization: Bearer` header from the HTTP request parts injected by
//! `StreamableHttpService` into `rmcp`'s extension map, compare against
//! `self.bearer_token`, and return an error result if they don't match. The
//! `health_check` tool skips auth unconditionally.

// All fields and input structs are part of the planned MCP tool API (see
// PLAN.md's "MCP tools" section). They are declared now for API design
// completeness; implementations are `todo!()` pending Stage 6 (MCP layer).
#![allow(dead_code)]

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
///   "content":   "Process pooling gives 10x speedup in Orki.",
///   "topic":     "orki-orchestration",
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

/// Input for the `delete_item` tool (mirrors `DELETE /v1/memory/:topic/items/*key`: ARCHIVE, not hard delete).
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct DeleteItemInput {
    pub key: String,
    #[serde(default)]
    pub topic: Option<String>,
}

/// Input for the `related_memory` tool (mirrors `GET /v1/memory/:topic/related`).
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RelatedInput {
    pub topic: String,
    pub query: String,
    #[serde(default)]
    pub k: Option<usize>,
}

/// Input for the `graph_context` tool (mirrors `GET /v1/memory/:topic/graph-context`).
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphContextInput {
    pub topic: String,
    pub query: String,
    #[serde(default)]
    pub k: Option<usize>,
    /// `all` (default) or `topic`.
    #[serde(default)]
    pub scope: Option<String>,
}

/// Input for the `graph_node` tool (mirrors `GET /v1/graph/node/:name`).
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphNodeInput {
    pub name: String,
    #[serde(default)]
    pub depth: Option<u8>,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Input for the `graph_path` tool (mirrors `GET /v1/graph/path?from=&to=`).
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphPathInput {
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub max_hops: Option<u8>,
    #[serde(default)]
    pub max_visited: Option<usize>,
}

/// Input for `code_files` / `code_purge` (mirrors `GET /v1/code/:repo/files`, `DELETE /v1/code/:repo`).
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct CodeRepoInput {
    pub repo: String,
}

/// Input for `code_facts` (mirrors `POST /v1/code/:repo/facts`).
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct CodeFactsInput {
    pub repo: String,
    #[serde(default)]
    pub updates: Vec<serde_json::Value>,
    #[serde(default)]
    pub deleted: Vec<String>,
    /// O5: optional client tree digest (empty update + matching digest short-circuits).
    #[serde(default)]
    pub digest: Option<String>,
}

#[derive(Clone)]
pub struct AgentMemoryTools {
    /// The memory service every tool handler delegates to. Stored as a
    /// trait object so this struct is independent of the concrete backend.
    pub memory: Arc<dyn MemoryService>,
    /// Optional bearer token. When `Some`, tool handlers should extract the
    /// `Authorization` header from the HTTP request parts stored in rmcp's
    /// extension map and reject calls that don't present a matching token.
    pub bearer_token: Option<String>,
    /// The tool router, populated by the `#[tool_router]` macro below.
    tool_router: ToolRouter<Self>,
}

impl AgentMemoryTools {
    /// Construct a new `AgentMemoryTools` from an `Arc<dyn MemoryService>`
    /// and an optional bearer token. The caller (typically `main.rs`)
    /// constructs the concrete `AgentMemory`, coerces it to
    /// `Arc<dyn MemoryService>`, and passes it here — this struct never
    /// names `AgentMemory` directly.
    pub fn new(memory: Arc<dyn MemoryService>, bearer_token: Option<String>) -> Self {
        let tool_router = Self::tool_router_core();
        #[cfg(feature = "entity-graph")]
        let tool_router = tool_router + Self::tool_router_graph();
        #[cfg(feature = "code-index")]
        let tool_router = tool_router + Self::tool_router_code();
        Self {
            memory,
            bearer_token,
            tool_router,
        }
    }
}

// ---------------------------------------------------------------------------
// Tool implementations
// ---------------------------------------------------------------------------

#[tool_router(router = tool_router_core, vis = "pub")]
impl AgentMemoryTools {
    /// Store (or overwrite) a memory item in `agent-memory-core`.
    ///
    /// MCP tool name: `store_insight`
    ///
    /// Input: [`StoreInsightInput`] — key, content, topic, tags, scope, importance, insight_type.
    /// Output: JSON object `{ "stored": true, "key": "<key>" }` on success.
    ///
    /// If `insight_type` is provided, it is automatically added as a `type:<value>` tag,
    /// deduplicated with existing tags.
    ///
    /// Auth: if `self.bearer_token` is `Some`, the caller's
    /// `Authorization: Bearer <token>` header must match (extracted from the
    /// HTTP request parts injected by `StreamableHttpService` into rmcp's
    /// extension map via `Extension<http::request::Parts>`).
    #[tool(
        description = "Store (or overwrite) a memory insight: embeds content, \
                           persists it in redb, indexes it for BM25 + vector + graph search. \
                           Optional insight_type is automatically tagged as type:<value>."
    )]
    pub async fn store_insight(
        &self,
        Parameters(input): Parameters<StoreInsightInput>,
        exts: rmcp::model::Extensions,
    ) -> String {
        if let Some(expected) = &self.bearer_token {
            let parts = exts.get::<axum::http::request::Parts>();
            let authorized = parts
                .and_then(|p| p.headers.get(axum::http::header::AUTHORIZATION))
                .and_then(|v| v.to_str().ok())
                .and_then(|h| h.strip_prefix("Bearer "))
                .map(|t| t == expected.as_str())
                .unwrap_or(false);
            if !authorized {
                return serde_json::json!({"error": "unauthorized"}).to_string();
            }
        }

        use agent_memory_core::{MemoryScope, Metadata, types::type_tag};
        use chrono::Utc;

        let scope = match input.scope.as_str() {
            "global" => MemoryScope::Global,
            "shared" => MemoryScope::Shared(vec![]),
            _ => MemoryScope::Topic(input.topic.clone()),
        };

        // Start with the provided tags
        let mut tags = input.tags.clone();

        // Inject type tag if insight_type is provided
        if let Some(ref insight_type) = input.insight_type {
            let type_tag_str = type_tag(insight_type);
            if !tags.contains(&type_tag_str) {
                tags.push(type_tag_str);
            }
        }

        let metadata = Metadata {
            topic: input.topic.clone(),
            related_topics: vec![],
            tags,
            scope,
            timestamp: Utc::now(),
            importance: input.importance,
        };

        match self
            .memory
            .store_insight(&input.key, &input.content, metadata)
            .await
        {
            Ok(()) => serde_json::json!({"stored": true, "key": input.key}).to_string(),
            Err(e) => {
                tracing::error!(tool = "store_insight", error = %e, "amem MCP tool error");
                serde_json::json!({"error": e.to_string()}).to_string()
            }
        }
    }

    /// Hybrid semantic + BM25 search over stored memory items.
    ///
    /// MCP tool name: `search_memory`
    ///
    /// Input: [`SearchMemoryInput`] — query string, optional topic, k, optional type_filter.
    /// Output: JSON array of `{ "key", "content", "score", "metadata" }` objects.
    ///
    /// Delegates to `AgentMemory::search_with_type` which runs Reciprocal Rank Fusion
    /// across the vector index and BM25 full-text index, applies a temporal decay
    /// multiplier to the fused scores, and optionally filters by insight type.
    ///
    /// If `type_filter` is provided, only results with a matching `type:*` tag are returned.
    #[tool(
        description = "Hybrid RRF semantic+BM25 search over stored memory items. \
                           Returns scored results in descending relevance order. \
                           Optional type_filter restricts results to a specific insight type."
    )]
    pub async fn search_memory(
        &self,
        Parameters(input): Parameters<SearchMemoryInput>,
        exts: rmcp::model::Extensions,
    ) -> String {
        if let Some(expected) = &self.bearer_token {
            let parts = exts.get::<axum::http::request::Parts>();
            let authorized = parts
                .and_then(|p| p.headers.get(axum::http::header::AUTHORIZATION))
                .and_then(|v| v.to_str().ok())
                .and_then(|h| h.strip_prefix("Bearer "))
                .map(|t| t == expected.as_str())
                .unwrap_or(false);
            if !authorized {
                return serde_json::json!({"error": "unauthorized"}).to_string();
            }
        }

        if let Some(msg) = bounded_count_err("k", input.k) {
            return serde_json::json!({ "error": msg }).to_string();
        }
        // Use search_with_type when type_filter is provided, otherwise use retrieve_semantic
        let search_result = if let Some(type_filter) = input.type_filter.clone() {
            if let Some(topic) = &input.topic {
                self.memory
                    .search_with_type(&input.query, topic, input.k, Some(type_filter))
                    .await
            } else {
                return serde_json::json!({"error": "type_filter requires a topic"}).to_string();
            }
        } else {
            self.memory
                .retrieve_semantic(input.topic.as_deref(), &input.query, input.k)
                .await
        };

        match search_result {
            Ok(results) => {
                let arr: Vec<serde_json::Value> = results
                    .into_iter()
                    .map(|(item, score)| {
                        serde_json::json!({
                            "key": item.key,
                            "content": item.content,
                            "score": score,
                            "metadata": item.metadata
                        })
                    })
                    .collect();
                serde_json::to_string(&arr)
                    .unwrap_or_else(|e| serde_json::json!({"error": e.to_string()}).to_string())
            }
            Err(e) => {
                tracing::error!(tool = "search_memory", error = %e, "amem MCP tool error");
                serde_json::json!({"error": e.to_string()}).to_string()
            }
        }
    }

    /// Retrieve memory items by tag.
    ///
    /// MCP tool name: `retrieve_by_tag`
    ///
    /// Input: [`RetrieveByTagInput`] — tag, limit.
    /// Output: JSON array of `{ "key", "content", "metadata" }` objects,
    ///         most-recent first.
    ///
    /// Delegates to `AgentMemory::retrieve_by_tag`.
    #[tool(description = "List memory items that carry a specific tag, most-recent first.")]
    pub async fn retrieve_by_tag(
        &self,
        Parameters(input): Parameters<RetrieveByTagInput>,
        exts: rmcp::model::Extensions,
    ) -> String {
        if let Some(expected) = &self.bearer_token {
            let parts = exts.get::<axum::http::request::Parts>();
            let authorized = parts
                .and_then(|p| p.headers.get(axum::http::header::AUTHORIZATION))
                .and_then(|v| v.to_str().ok())
                .and_then(|h| h.strip_prefix("Bearer "))
                .map(|t| t == expected.as_str())
                .unwrap_or(false);
            if !authorized {
                return serde_json::json!({"error": "unauthorized"}).to_string();
            }
        }

        if let Some(msg) = bounded_count_err("limit", input.limit) {
            return serde_json::json!({ "error": msg }).to_string();
        }
        match self.memory.retrieve_by_tag(&input.tag, input.limit).await {
            Ok(items) => {
                let arr: Vec<serde_json::Value> = items
                    .into_iter()
                    .map(|item| {
                        serde_json::json!({
                            "key": item.key,
                            "content": item.content,
                            "metadata": item.metadata
                        })
                    })
                    .collect();
                serde_json::to_string(&arr)
                    .unwrap_or_else(|e| serde_json::json!({"error": e.to_string()}).to_string())
            }
            Err(e) => {
                tracing::error!(tool = "retrieve_by_tag", error = %e, "amem MCP tool error");
                serde_json::json!({"error": e.to_string()}).to_string()
            }
        }
    }

    /// Retrieve a compact catalog of all memory items accessible to a topic.
    ///
    /// MCP tool name: `catalog_memory`
    ///
    /// Input: [`CatalogMemoryInput`] — topic name.
    /// Output: JSON array of `CatalogEntry` objects with key, title, type, tags, importance, timestamp.
    ///
    /// Includes items scoped to the topic, global items, and shared items visible to the topic,
    /// sorted by importance descending.
    ///
    /// Useful for browsing/orientation without full content retrieval.
    #[tool(
        description = "Retrieve a compact catalog (key, title, type, tags, importance) \
                           of a topic's memory items for orientation and browsing."
    )]
    pub async fn catalog_memory(
        &self,
        Parameters(input): Parameters<CatalogMemoryInput>,
        exts: rmcp::model::Extensions,
    ) -> String {
        if let Some(expected) = &self.bearer_token {
            let parts = exts.get::<axum::http::request::Parts>();
            let authorized = parts
                .and_then(|p| p.headers.get(axum::http::header::AUTHORIZATION))
                .and_then(|v| v.to_str().ok())
                .and_then(|h| h.strip_prefix("Bearer "))
                .map(|t| t == expected.as_str())
                .unwrap_or(false);
            if !authorized {
                return serde_json::json!({"error": "unauthorized"}).to_string();
            }
        }

        match self.memory.catalog(&input.topic).await {
            Ok(entries) => serde_json::to_string(&entries)
                .unwrap_or_else(|e| serde_json::json!({"error": e.to_string()}).to_string()),
            Err(e) => {
                tracing::error!(tool = "catalog_memory", error = %e, "amem MCP tool error");
                serde_json::json!({"error": e.to_string()}).to_string()
            }
        }
    }

    /// Upsert (insert or enrich) a memory item.
    ///
    /// MCP tool name: `upsert_insight`
    ///
    /// Input: [`UpsertInsightInput`] — key, content, topic, tags, scope, importance, insight_type.
    /// Output: JSON object `{ "key": "<key>", "outcome": "created"|"enriched" }`.
    ///
    /// If the key is new, creates a fresh item. If the key exists, enriches it by:
    /// - Merging content (appending new lines)
    /// - Unioning tags
    /// - Maximizing importance
    /// - Updating timestamp
    ///
    /// Like `store_insight`, if `insight_type` is provided, it is automatically added
    /// as a `type:<value>` tag.
    ///
    /// Delegates to `AgentMemory::upsert_insight`.
    #[tool(
        description = "Upsert (insert or enrich) a memory item. If the key exists, \
                           merges content and tags instead of overwriting. Returns whether \
                           the item was newly created or enriched."
    )]
    pub async fn upsert_insight(
        &self,
        Parameters(input): Parameters<UpsertInsightInput>,
        exts: rmcp::model::Extensions,
    ) -> String {
        if let Some(expected) = &self.bearer_token {
            let parts = exts.get::<axum::http::request::Parts>();
            let authorized = parts
                .and_then(|p| p.headers.get(axum::http::header::AUTHORIZATION))
                .and_then(|v| v.to_str().ok())
                .and_then(|h| h.strip_prefix("Bearer "))
                .map(|t| t == expected.as_str())
                .unwrap_or(false);
            if !authorized {
                return serde_json::json!({"error": "unauthorized"}).to_string();
            }
        }

        use agent_memory_core::{MemoryItem, MemoryScope, Metadata, types::type_tag};
        use chrono::Utc;

        let scope = match input.scope.as_str() {
            "global" => MemoryScope::Global,
            "shared" => MemoryScope::Shared(vec![]),
            _ => MemoryScope::Topic(input.topic.clone()),
        };

        // Start with the provided tags
        let mut tags = input.tags.clone();

        // Inject type tag if insight_type is provided
        if let Some(ref insight_type) = input.insight_type {
            let type_tag_str = type_tag(insight_type);
            if !tags.contains(&type_tag_str) {
                tags.push(type_tag_str);
            }
        }

        let metadata = Metadata {
            topic: input.topic.clone(),
            related_topics: vec![],
            tags,
            scope,
            timestamp: Utc::now(),
            importance: input.importance,
        };

        let item = MemoryItem {
            key: input.key.clone(),
            content: input.content.clone(),
            metadata,
        };

        match self.memory.upsert_insight(item).await {
            Ok(outcome) => serde_json::json!({
                "key": outcome.key(),
                "outcome": outcome.as_str()
            })
            .to_string(),
            Err(e) => {
                tracing::error!(tool = "upsert_insight", error = %e, "amem MCP tool error");
                serde_json::json!({"error": e.to_string()}).to_string()
            }
        }
    }

    /// Trigger a decay/merge/eviction consolidation pass.
    ///
    /// MCP tool name: `consolidate_memory`
    ///
    /// Input: [`ConsolidateMemoryInput`] — optional overrides for each
    ///        `ConsolidateOptions` field; omitted fields use the core defaults.
    /// Output: JSON object matching `agent_memory_core::ConsolidationReport`
    ///         (duplicates_merged, conflicts_detected,
    ///          conflict_candidates_evaluated, conflict_candidates_capped,
    ///          memories_rescored, memories_archived,
    ///          memories_hard_deleted, quantizer_recalibrated).
    ///
    /// Delegates to `AgentMemory::consolidate`.
    #[tool(
        description = "Run one decay/merge/eviction consolidation pass over all stored \
                           memory items. Returns a ConsolidationReport summarising what changed."
    )]
    pub async fn consolidate_memory(
        &self,
        Parameters(input): Parameters<ConsolidateMemoryInput>,
        exts: rmcp::model::Extensions,
    ) -> String {
        if let Some(expected) = &self.bearer_token {
            let parts = exts.get::<axum::http::request::Parts>();
            let authorized = parts
                .and_then(|p| p.headers.get(axum::http::header::AUTHORIZATION))
                .and_then(|v| v.to_str().ok())
                .and_then(|h| h.strip_prefix("Bearer "))
                .map(|t| t == expected.as_str())
                .unwrap_or(false);
            if !authorized {
                return serde_json::json!({"error": "unauthorized"}).to_string();
            }
        }

        if let Err(msg) = input.validate() {
            return serde_json::json!({ "error": format!("bad request: {msg}") }).to_string();
        }

        // Convert through the shared mapping (spec-01 Phase 2, R12) — the
        // same `into_core_options` the REST `POST /v1/memory/consolidate`
        // handler uses, so the two surfaces cannot drift.
        let opts = input.into_core_options();
        match self.memory.consolidate(opts).await {
            Ok(report) => serde_json::to_string(&report)
                .unwrap_or_else(|e| serde_json::json!({"error": e.to_string()}).to_string()),
            Err(e) => {
                tracing::error!(tool = "consolidate_memory", error = %e, "amem MCP tool error");
                serde_json::json!({"error": e.to_string()}).to_string()
            }
        }
    }

    /// Liveness probe — always returns `ok`, no auth required.
    ///
    /// MCP tool name: `health_check`
    ///
    /// Input: none (empty arguments object).
    /// Output: JSON object `{ "status": "ok", "timestamp": "<RFC3339>" }`.
    ///
    /// Intentionally does **not** touch `AgentMemory` or any storage
    /// subsystem — this probe must never fail due to those being
    /// uninitialised or unavailable.
    #[tool(
        description = "Liveness probe. Returns {\"status\":\"ok\"} with the current \
                           timestamp. Never requires auth, never touches AgentMemory storage."
    )]
    pub fn health_check(&self) -> String {
        // This is the one tool with a real (non-todo!) body: it is deliberately
        // trivial and must never panic regardless of subsystem state.
        let ts = chrono::Utc::now().to_rfc3339();
        format!("{{\"status\":\"ok\",\"timestamp\":\"{ts}\"}}")
    }

    // -----------------------------------------------------------------------
    // NEED-015: tools mirroring the REST routes that had no MCP tool.
    // -----------------------------------------------------------------------

    /// Get one memory item by key (mirrors `GET /v1/memory/:topic/items/*key`).
    #[tool(
        description = "Fetch one memory item by its exact key. Returns the stored item (key, content, \
                           metadata) or null when the key is not live. Use after catalog/search to pull the \
                           full detail of a single insight."
    )]
    pub async fn get_item(&self, Parameters(input): Parameters<GetItemInput>) -> String {
        match self.memory.get_item(&input.key).await {
            Ok(Some(item)) => serde_json::json!({ "item": item }).to_string(),
            Ok(None) => serde_json::json!({ "item": null, "key": input.key }).to_string(),
            Err(e) => serde_json::json!({ "error": e.to_string() }).to_string(),
        }
    }

    /// Archive (soft delete) one memory item by key (mirrors `DELETE /v1/memory/:topic/items/*key`).
    #[tool(
        description = "Archive (soft-delete) one memory item by its exact key. The item leaves live \
                           retrieval and stays in ARCHIVE for the grace period; nothing is permanently deleted."
    )]
    pub async fn delete_item(&self, Parameters(input): Parameters<DeleteItemInput>) -> String {
        match self.memory.archive_item(&input.key).await {
            Ok(()) => serde_json::json!({ "archived": true, "key": input.key }).to_string(),
            Err(e) => serde_json::json!({ "error": e.to_string() }).to_string(),
        }
    }

    /// Concept-graph expanded, cross-topic retrieval (mirrors `GET /v1/memory/:topic/related`).
    #[tool(
        description = "Concept-graph expanded retrieval: expands the query's concepts one hop in the \
                           co-occurrence graph and runs the hybrid fusion. Same result shape as search_memory. \
                           Measured weaker than plain search on the 24-question gold set — prefer search_memory \
                           unless exploring related concepts."
    )]
    pub async fn related_memory(&self, Parameters(input): Parameters<RelatedInput>) -> String {
        let k = match bounded_count_err("k", input.k.unwrap_or(10)) {
            None => input.k.unwrap_or(10),
            Some(msg) => return serde_json::json!({ "error": msg }).to_string(),
        };
        match self
            .memory
            .retrieve_related(&input.topic, &input.query, k)
            .await
        {
            Ok(results) => {
                let arr: Vec<serde_json::Value> = results
                    .into_iter()
                    .map(|(item, score)| {
                        serde_json::json!({
                            "key": item.key,
                            "content": item.content,
                            "score": score,
                            "metadata": item.metadata
                        })
                    })
                    .collect();
                serde_json::json!({ "count": arr.len(), "results": arr }).to_string()
            }
            Err(e) => serde_json::json!({ "error": e.to_string() }).to_string(),
        }
    }
}

// The graph and code tools live in their own `#[tool_router]` impls (named routers merged in
// `new()`): rmcp's `#[tool_router]` expands a reference to every `#[tool]` method in its impl
// block, so a `#[cfg(feature)]`-gated method inside the main block broke `cargo check -p
// agent-memory-mcp` without `entity-graph` (F25, Opus full-codebase review 2026-12-16).
#[cfg(feature = "entity-graph")]
#[tool_router(router = tool_router_graph, vis = "pub")]
impl AgentMemoryTools {
    /// Retrieve memory items the ENTITY GRAPH selects for a query.
    ///
    /// MCP tool name: `graph_lane`
    ///
    /// Why this tool exists (2026-09-29): the graph was reachable to an agent ONLY
    /// as text injected by a host hook — the MCP surface exposed no graph tool at
    /// all, so no agent could *ask* for the graph. Consumption could therefore
    /// never be certified: a model only ever *received* graph context, never
    /// requested it. This tool makes the graph agent-initiated.
    ///
    /// Input: `query` (required), `k` (default 5), optional `exclude_keys`
    /// (comma-separated) so a caller can pass the keys it already has and receive
    /// only the graph's *incremental* items, and optional `hops` (spec-26;
    /// default `agent_memory_core::graph_retrieval::DEFAULT_HOPS`) and optional
    /// `relations` (spec-27; default
    /// `agent_memory_core::graph_retrieval::DEFAULT_RELATION_TARGETS`).
    /// Output: `{ "lane": "ok|empty", "items": [ { ..item, matched_entities,
    /// entity_count, hop, seed_count, path, via_relations, relation_count } ],
    /// "relations": [ { source, target, description, matched_terms,
    /// evidence_items } ], "stats": { .. } }`.
    ///
    /// Fail-open, like the rest of the graph surface: an unavailable graph returns
    /// an empty lane, never an error — a sparse graph must not break a session.
    /// The one exception is an out-of-range `hops`, which is an INPUT error
    /// (`{"error": ...}`), because the caller must learn the request was wrong,
    /// not receive a plausible-looking empty lane.
    #[tool(
        description = "Retrieve memory items the entity graph SELECTS for a query (entity -> items, \
                           each labelled with the entity that led to it). Use when the question is \
                           relational ('what links X to Y', 'what do we know about Z') rather than a \
                           keyword lookup. Returns items the plain search may miss; pass exclude_keys \
                           with keys you already have to get only the incremental ones. \
                           `hops` (1-3) controls traversal depth beyond the directly matched entities; \
                           hops > 1 is opt-in and unmeasured-by-default. \
                           `relations` (bool) also matches relations by their own text and \
                           returns the items they were extracted from."
    )]
    pub async fn graph_lane(
        &self,
        Parameters(input): Parameters<GraphLaneInput>,
        exts: rmcp::model::Extensions,
    ) -> String {
        if let Some(expected) = &self.bearer_token {
            let parts = exts.get::<axum::http::request::Parts>();
            let authorized = parts
                .and_then(|p| p.headers.get(axum::http::header::AUTHORIZATION))
                .and_then(|v| v.to_str().ok())
                .and_then(|h| h.strip_prefix("Bearer "))
                .map(|t| t == expected.as_str())
                .unwrap_or(false);
            if !authorized {
                tracing::warn!(tool = "graph_lane", "amem MCP tool error: unauthorized");
                return serde_json::json!({ "error": "unauthorized" }).to_string();
            }
        }
        let k = input.k.unwrap_or(5);
        if let Some(msg) = bounded_count_err("k", k) {
            return serde_json::json!({ "error": msg }).to_string();
        }
        let excluded: std::collections::HashSet<String> = input
            .exclude_keys
            .as_deref()
            .unwrap_or("")
            .split(',')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .collect();
        let hops = input
            .hops
            .unwrap_or(agent_memory_core::graph_retrieval::DEFAULT_HOPS);
        if !(1..=3).contains(&hops) {
            return serde_json::json!({ "error": "hops must be 1..=3" }).to_string();
        }
        let lane = agent_memory_core::graph_retrieval::LaneConfig {
            hops,
            relation_targets: input
                .relations
                .unwrap_or(agent_memory_core::graph_retrieval::DEFAULT_RELATION_TARGETS),
            ..agent_memory_core::graph_retrieval::LaneConfig::default()
        };
        match self
            .memory
            .graph_lane_retrieve_with(&input.query, k + excluded.len(), lane)
            .await
        {
            Ok(outcome) => {
                let items: Vec<serde_json::Value> = outcome
                    .items
                    .into_iter()
                    .filter(|h| !excluded.contains(&h.item.key))
                    .take(k)
                    .map(|h| {
                        let mut v = match serde_json::to_value(&h.item) {
                            Ok(serde_json::Value::Object(m)) => serde_json::Value::Object(m),
                            _ => serde_json::json!({ "key": h.item.key }),
                        };
                        if let Some(obj) = v.as_object_mut() {
                            obj.insert(
                                "matched_entities".into(),
                                serde_json::json!(h.matched_entities),
                            );
                            obj.insert(
                                "entity_count".into(),
                                serde_json::json!(h.matched_entities.len()),
                            );
                            obj.insert("hop".into(), serde_json::json!(h.hop));
                            obj.insert("seed_count".into(), serde_json::json!(h.seed_count));
                            obj.insert("path".into(), serde_json::json!(h.path));
                            obj.insert("via_relations".into(), serde_json::json!(h.via_relations));
                            obj.insert(
                                "relation_count".into(),
                                serde_json::json!(h.relation_count),
                            );
                        }
                        v
                    })
                    .collect();
                let relations: Vec<serde_json::Value> = outcome
                    .relations
                    .iter()
                    .map(|m| {
                        serde_json::json!({
                            "source": m.source,
                            "target": m.target,
                            "description": m.description,
                            "matched_terms": m.matched_terms,
                            "evidence_items": m.evidence_items.len(),
                        })
                    })
                    .collect();
                let lane_label = if items.is_empty() { "empty" } else { "ok" };
                serde_json::json!({
                    "lane": lane_label,
                    "items": items,
                    "relations": relations,
                    "stats": outcome.stats,
                })
                .to_string()
            }
            Err(e) => {
                // Fail-open by design: an unavailable/sparse graph yields an empty
                // lane, not an error. Matches the hook's fail-open behaviour.
                tracing::debug!(tool = "graph_lane", error = %e, "graph lane unavailable; returning empty");
                serde_json::json!({ "lane": "empty", "items": [] }).to_string()
            }
        }
    }

    /// The entity-graph context (mirrors `GET /v1/memory/:topic/graph-context`).
    #[tool(
        description = "Retrieve the entity-graph CONTEXT for a query: matched entities with their \
                           descriptions and the relations among them, scoped to a topic (`scope`: all|topic). \
                           Use for 'what do we know about X' orientation; graph_lane returns the items the \
                           graph selects, this returns the entities and relations themselves."
    )]
    pub async fn graph_context(&self, Parameters(input): Parameters<GraphContextInput>) -> String {
        let mode = match agent_memory_core::entity_graph_nav::ScopeMode::parse(
            input.scope.as_deref(),
        ) {
            Some(m) => m,
            None => {
                return serde_json::json!({ "error": format!("scope must be `all` or `topic`, got {:?}", input.scope) })
                    .to_string();
            }
        };
        let k = match bounded_count_err("k", input.k.unwrap_or(12)) {
            None => input.k.unwrap_or(12),
            Some(msg) => return serde_json::json!({ "error": msg }).to_string(),
        };
        match self
            .memory
            .entity_graph_context(&input.query, k, &input.topic, mode)
            .await
        {
            Ok(ctx) => serde_json::json!({ "context": ctx }).to_string(),
            Err(e) => serde_json::json!({ "error": e.to_string() }).to_string(),
        }
    }

    /// One graph node and its neighbourhood (mirrors `GET /v1/graph/node/:name`).
    #[tool(
        description = "Look up a graph node by name (entity, or code node such as \
                           'repo:path::Type::method' / 'repo:path::fn') and return it with its one-hop \
                           neighbours (depth 0 = the node alone). Answers 'what touches X'."
    )]
    pub async fn graph_node(&self, Parameters(input): Parameters<GraphNodeInput>) -> String {
        let depth = input.depth.unwrap_or(1).min(3);
        let limit = input.limit.unwrap_or(50).min(1000);
        match self.memory.entity_graph_node(&input.name, depth, limit).await {
            Ok(Some(view)) => serde_json::json!({ "node": view }).to_string(),
            Ok(None) => serde_json::json!({ "error": format!("entity `{}` is not in the graph", input.name) })
                .to_string(),
            Err(e) => serde_json::json!({ "error": e.to_string() }).to_string(),
        }
    }

    /// Shortest path between two graph nodes (mirrors `GET /v1/graph/path`).
    #[tool(
        description = "Find the shortest path between two graph nodes (`from`, `to`). Returns the path, \
                           its length and whether the search was cut short (`max_hops` <= 8, \
                           `max_visited` <= 20000)."
    )]
    pub async fn graph_path(&self, Parameters(input): Parameters<GraphPathInput>) -> String {
        let hops = input.max_hops.unwrap_or(3).min(8);
        let visited = input.max_visited.unwrap_or(20_000).min(20_000);
        match self
            .memory
            .entity_graph_path(&input.from, &input.to, hops, visited)
            .await
        {
            Ok(view) => serde_json::json!({ "path": view }).to_string(),
            Err(e) => serde_json::json!({ "error": e.to_string() }).to_string(),
        }
    }

    /// Graph contents per topic (mirrors `GET /v1/graph/topics`).
    #[tool(
        description = "List what the graph holds per topic (entity and item counts, derived from the \
                           first path segment of each entity's item keys)."
    )]
    pub async fn graph_topics(&self) -> String {
        match self.memory.entity_graph_topics().await {
            Ok(topics) => {
                let count = topics.len();
                serde_json::json!({ "count": count, "topics": topics }).to_string()
            }
            Err(e) => serde_json::json!({ "error": e.to_string() }).to_string(),
        }
    }

    /// Graph size and corpus coverage (mirrors `GET /v1/graph/stats`).
    #[tool(
        description = "Graph size and corpus coverage: entities, relations, items covered, knowledge vs \
                           telemetry items, knowledge_coverage."
    )]
    pub async fn graph_stats(&self) -> String {
        match self.memory.graph_stats().await {
            Ok(stats) => serde_json::json!({ "stats": stats }).to_string(),
            Err(e) => serde_json::json!({ "error": e.to_string() }).to_string(),
        }
    }
}

#[cfg(feature = "code-index")]
#[tool_router(router = tool_router_code, vis = "pub")]
impl AgentMemoryTools {
    /// Stored code files for a repo (mirrors `GET /v1/code/:repo/files`).
    #[tool(
        description = "List the code files the store has facts for in one repo: path -> sha256 plus the \
                           extractor version (a client whose version differs must reparse every file)."
    )]
    pub async fn code_files(&self, Parameters(input): Parameters<CodeRepoInput>) -> String {
        match self.memory.code_files_index(&input.repo).await {
            Ok((files, extractor_version)) => serde_json::json!({
                "repo": input.repo,
                "extractor_version": extractor_version,
                "files": files
            })
            .to_string(),
            Err(e) => serde_json::json!({ "error": e.to_string() }).to_string(),
        }
    }

    /// Apply code facts for a repo (mirrors `POST /v1/code/:repo/facts`).
    #[tool(
        description = "Apply code-graph delta facts for one repo: `updates` (objects shaped like \
                           FileFactsUpdate: path, sha256, facts, extractor_version) and `deleted` paths. \
                           Use `amem index <path> --base-url ...` for the full client; this tool is the raw delta."
    )]
    pub async fn code_facts(&self, Parameters(input): Parameters<CodeFactsInput>) -> String {
        let mut updates = Vec::with_capacity(input.updates.len());
        for u in input.updates {
            match serde_json::from_value::<agent_memory_core::code_index::FileFactsUpdate>(u) {
                Ok(up) => {
                    if up.path.contains('\0') || up.path.starts_with('/') {
                        return serde_json::json!({ "error": format!("invalid path {:?}", up.path) })
                            .to_string();
                    }
                    updates.push(up);
                }
                Err(e) => {
                    return serde_json::json!({ "error": format!("invalid update: {e}") })
                        .to_string();
                }
            }
        }
        match self
            .memory
            .code_index_apply(&input.repo, updates, input.deleted, input.digest.as_deref())
            .await
        {
            Ok(report) => serde_json::json!({ "report": report }).to_string(),
            Err(e) => serde_json::json!({ "error": e.to_string() }).to_string(),
        }
    }

    /// Remove every code row of a repo (mirrors `DELETE /v1/code/:repo`).
    #[tool(
        description = "Purge every code row one repo owns (entities, relations, file states). The repair \
                           path for an unreadable code state; a purge is permanent."
    )]
    pub async fn code_purge(&self, Parameters(input): Parameters<CodeRepoInput>) -> String {
        match self.memory.code_purge(&input.repo).await {
            Ok(rows_removed) => {
                serde_json::json!({ "repo": input.repo, "rows_removed": rows_removed }).to_string()
            }
            Err(e) => serde_json::json!({ "error": e.to_string() }).to_string(),
        }
    }
}

// ---------------------------------------------------------------------------
// ServerHandler wiring
// ---------------------------------------------------------------------------

#[tool_handler(router = self.tool_router)]
impl ServerHandler for AgentMemoryTools {
    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use agent_memory_core::{
        AgentMemory, MemoryService,
        config::{MemoryConfig, VectorBackendKind},
        embedder::MockEmbedder,
    };

    fn make_config(subdir: &str) -> MemoryConfig {
        let data_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..") // crates/
            .join("..") // workspace root
            .join("_tmp")
            .join(subdir);
        if data_dir.exists() {
            let _ = std::fs::remove_dir_all(&data_dir);
        }
        std::fs::create_dir_all(&data_dir).expect("failed to create _tmp data dir");
        MemoryConfig {
            data_dir,
            embedding_dim: 8,
            calibration_sample_size: 4,
            vector_backend: VectorBackendKind::Hnsw,
            concept_graph_enabled: true,
        }
    }

    async fn make_memory(config: MemoryConfig) -> Arc<dyn MemoryService> {
        Arc::new(
            AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
                .await
                .expect("AgentMemory::new failed"),
        )
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_health_check_tool() {
        let data_dir = tempfile::tempdir().unwrap();
        let config = MemoryConfig {
            data_dir: data_dir.path().to_path_buf(),
            embedding_dim: 8,
            calibration_sample_size: 4,
            vector_backend: VectorBackendKind::Hnsw,
            concept_graph_enabled: true,
        };
        let memory: Arc<dyn agent_memory_core::MemoryService> = Arc::new(
            AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
                .await
                .unwrap(),
        );

        let tools = AgentMemoryTools::new(memory, None);
        let result = tools.health_check();

        let json: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(json["status"], "ok");
        assert!(
            json["timestamp"].is_string(),
            "timestamp should be a string"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn store_insight_tool_with_insight_type_adds_type_tag() {
        let config = make_config("mcp-store-insight-type-tag");
        let memory = make_memory(config).await;
        let tools = AgentMemoryTools::new(memory.clone(), None);

        let store_result = tools
            .store_insight(
                Parameters(StoreInsightInput {
                    key: "test-finding-key".into(),
                    content: "Process pooling gives 10x speedup".into(),
                    topic: "orki".into(),
                    tags: vec!["performance".into()],
                    scope: "topic".into(),
                    importance: 0.8,
                    insight_type: Some("finding".into()),
                }),
                rmcp::model::Extensions::new(),
            )
            .await;

        let store_json: serde_json::Value =
            serde_json::from_str(&store_result).expect("store_insight returned invalid JSON");
        assert_eq!(store_json["stored"], true);
        assert_eq!(store_json["key"], "test-finding-key");

        // Verify the item was stored with the type tag injected
        let item_opt = memory
            .get_item("test-finding-key")
            .await
            .expect("get_item failed");
        assert!(item_opt.is_some(), "item should exist");
        let item = item_opt.unwrap();
        assert!(
            item.metadata.tags.contains(&"type:finding".into()),
            "tags should contain 'type:finding', got: {:?}",
            item.metadata.tags
        );
        assert!(
            item.metadata.tags.contains(&"performance".into()),
            "tags should contain 'performance', got: {:?}",
            item.metadata.tags
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn search_memory_tool_with_type_filter_filters_results() {
        let config = make_config("mcp-search-with-type-filter");
        let memory = make_memory(config).await;
        let tools = AgentMemoryTools::new(memory.clone(), None);

        // Store two insights with different types
        tools
            .store_insight(
                Parameters(StoreInsightInput {
                    key: "finding-1".into(),
                    content: "Process pooling gives speedup".into(),
                    topic: "orki".into(),
                    tags: vec!["performance".into()],
                    scope: "topic".into(),
                    importance: 0.8,
                    insight_type: Some("finding".into()),
                }),
                rmcp::model::Extensions::new(),
            )
            .await;

        tools
            .store_insight(
                Parameters(StoreInsightInput {
                    key: "paper-1".into(),
                    content: "Attention is all you need transformers".into(),
                    topic: "orki".into(),
                    tags: vec!["ml".into()],
                    scope: "topic".into(),
                    importance: 0.9,
                    insight_type: Some("paper".into()),
                }),
                rmcp::model::Extensions::new(),
            )
            .await;

        // Store a few more items so HNSW has enough calibration data
        for i in 2..5 {
            tools
                .store_insight(
                    Parameters(StoreInsightInput {
                        key: format!("finding-{i}"),
                        content: format!("Finding number {i}"),
                        topic: "orki".into(),
                        tags: vec![],
                        scope: "topic".into(),
                        importance: 0.5,
                        insight_type: Some("finding".into()),
                    }),
                    rmcp::model::Extensions::new(),
                )
                .await;
        }

        // Note: flush() is not exposed through the MemoryService trait.
        // Give the background commit task a moment to process the stores.
        tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;

        // Search with type_filter="finding"
        let search_result = tools
            .search_memory(
                Parameters(SearchMemoryInput {
                    query: "speedup".into(),
                    topic: Some("orki".into()),
                    k: 10,
                    type_filter: Some("finding".into()),
                }),
                rmcp::model::Extensions::new(),
            )
            .await;

        let search_json: serde_json::Value =
            serde_json::from_str(&search_result).expect("search_memory returned invalid JSON");
        assert!(search_json.is_array(), "result should be an array");

        // All results should have type:finding tag
        if let Some(arr) = search_json.as_array() {
            for result in arr {
                let metadata = result.get("metadata").expect("should have metadata");
                let tags = metadata.get("tags").expect("should have tags");
                assert!(
                    tags.as_array()
                        .map(|t| t.iter().any(|tag| tag.as_str() == Some("type:finding")))
                        .unwrap_or(false),
                    "all results should have type:finding tag, got: {result}"
                );
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn catalog_memory_tool_returns_entries() {
        let config = make_config("mcp-catalog-memory");
        let memory = make_memory(config).await;
        let tools = AgentMemoryTools::new(memory.clone(), None);

        // Store some insights
        tools
            .store_insight(
                Parameters(StoreInsightInput {
                    key: "key-1".into(),
                    content: "# Finding Title\nSome content".into(),
                    topic: "test-topic".into(),
                    tags: vec!["tag1".into()],
                    scope: "topic".into(),
                    importance: 0.9,
                    insight_type: Some("finding".into()),
                }),
                rmcp::model::Extensions::new(),
            )
            .await;

        tools
            .store_insight(
                Parameters(StoreInsightInput {
                    key: "key-2".into(),
                    content: "# Paper Title\nPaper content".into(),
                    topic: "test-topic".into(),
                    tags: vec!["tag2".into()],
                    scope: "topic".into(),
                    importance: 0.7,
                    insight_type: Some("paper".into()),
                }),
                rmcp::model::Extensions::new(),
            )
            .await;

        // Retrieve catalog
        let catalog_result = tools
            .catalog_memory(
                Parameters(CatalogMemoryInput {
                    topic: "test-topic".into(),
                }),
                rmcp::model::Extensions::new(),
            )
            .await;

        let catalog_json: serde_json::Value =
            serde_json::from_str(&catalog_result).expect("catalog_memory returned invalid JSON");
        assert!(catalog_json.is_array(), "result should be an array");

        let entries = catalog_json.as_array().expect("should be array");
        assert_eq!(entries.len(), 2, "should have 2 catalog entries");

        // First entry should be key-1 (higher importance)
        assert_eq!(entries[0]["key"], "key-1");
        assert_eq!(entries[0]["title"], "Finding Title");
        assert_eq!(entries[0]["insight_type"], "finding");
        assert!(
            entries[0]["tags"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t.as_str() == Some("tag1")),
            "should have tag1"
        );
        assert!(
            !entries[0]["tags"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t.as_str() == Some("type:finding")),
            "should not have type: prefix in filtered tags"
        );

        // Second entry should be key-2 (lower importance)
        assert_eq!(entries[1]["key"], "key-2");
        assert_eq!(entries[1]["title"], "Paper Title");
        assert_eq!(entries[1]["insight_type"], "paper");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn upsert_insight_tool_creates_then_enriches() {
        let config = make_config("mcp-upsert-insight");
        let memory = make_memory(config).await;
        let tools = AgentMemoryTools::new(memory.clone(), None);

        // First upsert: create
        let upsert_result_1 = tools
            .upsert_insight(
                Parameters(UpsertInsightInput {
                    key: "upsert-key".into(),
                    content: "First version of the insight".into(),
                    topic: "test-topic".into(),
                    tags: vec!["tag-a".into()],
                    scope: "topic".into(),
                    importance: 0.6,
                    insight_type: Some("finding".into()),
                }),
                rmcp::model::Extensions::new(),
            )
            .await;

        let json_1: serde_json::Value =
            serde_json::from_str(&upsert_result_1).expect("first upsert returned invalid JSON");
        assert_eq!(json_1["key"], "upsert-key");
        assert_eq!(
            json_1["outcome"], "created",
            "first upsert should return 'created'"
        );

        // Verify the item was stored
        let item_opt = memory
            .get_item("upsert-key")
            .await
            .expect("get_item failed");
        assert!(item_opt.is_some());
        let item_1 = item_opt.unwrap();
        assert_eq!(item_1.content, "First version of the insight");
        assert!(
            item_1.metadata.tags.contains(&"type:finding".into()),
            "should have type:finding tag"
        );
        assert!(
            item_1.metadata.tags.contains(&"tag-a".into()),
            "should have tag-a"
        );

        // Second upsert: enrich (same key, different content/tags/importance)
        let upsert_result_2 = tools
            .upsert_insight(
                Parameters(UpsertInsightInput {
                    key: "upsert-key".into(),
                    content: "Second version added\nNew line".into(),
                    topic: "test-topic".into(),
                    tags: vec!["tag-b".into()],
                    scope: "topic".into(),
                    importance: 0.8,
                    insight_type: Some("finding".into()),
                }),
                rmcp::model::Extensions::new(),
            )
            .await;

        let json_2: serde_json::Value =
            serde_json::from_str(&upsert_result_2).expect("second upsert returned invalid JSON");
        assert_eq!(json_2["key"], "upsert-key");
        assert_eq!(
            json_2["outcome"], "enriched",
            "second upsert should return 'enriched'"
        );

        // Verify the item was enriched
        let item_opt = memory
            .get_item("upsert-key")
            .await
            .expect("get_item failed");
        assert!(item_opt.is_some());
        let item_2 = item_opt.unwrap();

        // Content should be merged (both lines present)
        assert!(
            item_2.content.contains("First version"),
            "merged content should contain first version"
        );
        assert!(
            item_2.content.contains("Second version added"),
            "merged content should contain second version"
        );
        assert!(
            item_2.content.contains("New line"),
            "merged content should contain new line"
        );

        // Tags should be unioned
        assert!(
            item_2.metadata.tags.contains(&"tag-a".into()),
            "should have tag-a from first upsert"
        );
        assert!(
            item_2.metadata.tags.contains(&"tag-b".into()),
            "should have tag-b from second upsert"
        );
        assert!(
            item_2.metadata.tags.contains(&"type:finding".into()),
            "should have type:finding tag (no duplicate)"
        );

        // Importance should be maximized
        assert_eq!(
            item_2.metadata.importance, 0.8,
            "importance should be max of 0.6 and 0.8"
        );
    }
}
