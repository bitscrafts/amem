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
}
