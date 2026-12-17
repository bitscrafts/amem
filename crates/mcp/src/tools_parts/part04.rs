// NEED-015 tools: the three methods below carry `#[tool(...)]`, which rmcp only expands
// inside a `#[tool_router]` impl block — without the attribute they compiled but were never
// registered (16 live tools vs 19 documented; Opus context-quality review 2026-12-17).
#[tool_router(router = tool_router_extra, vis = "pub")]
impl AgentMemoryTools {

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
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build()).with_instructions(
            "amem is a long-lived agent memory store. Call search_memory or catalog_memory before \
             starting a task; store_insight/upsert_insight to save a durable insight (knowledge \
             only: workspace/activity/* rows are telemetry and are excluded from the graph, the \
             no-loss gate populations and knowledge coverage). get_item fetches one item by key, \
             delete_item archives it, graph_context/graph_lane/graph_node/graph_path/graph_topics \
             read the entity graph, and code_files/code_facts/code_purge manage per-repo code \
             graphs. Send X-Amem-No-Track: 1 on evaluation reads to avoid moving the usage \
             counters that feed the decay clock.",
        )
    }
}
