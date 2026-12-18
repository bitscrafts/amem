// NEED-021 code-query tools in their own router (rmcp expands `#[tool]` only inside a
// `#[tool_router]` impl; part04 was already at the 450-line limit).
#[cfg(feature = "code-index")]
#[tool_router(router = tool_router_code_query, vis = "pub")]
impl AgentMemoryTools {
    /// MCP tool name: `code_symbols` (NEED-021)
    #[cfg(feature = "code-index")]
    #[tool(
        description = "Search the indexed code graph for code symbols (functions, structs, modules) \
                           whose name contains a substring, optionally scoped to one repo. Returns entity \
                           names `<repo>:<path>::<module>::<symbol>` with their one-line description; \
                           pair with code_callers/code_impact to see who uses a symbol."
    )]
    pub async fn code_symbols(&self, Parameters(input): Parameters<CodeSymbolsInput>) -> String {
        let limit = match bounded_count_err("limit", input.limit.unwrap_or(10)) {
            None => input.limit.unwrap_or(10),
            Some(msg) => return serde_json::json!({ "error": msg }).to_string(),
        };
        match self
            .memory
            .code_symbols(&input.query, input.repo.as_deref(), limit)
            .await
        {
            Ok(res) => serde_json::to_string(&res).unwrap_or_else(|e| serde_json::json!({ "error": e.to_string() }).to_string()),
            Err(e) => serde_json::json!({ "error": e.to_string() }).to_string(),
        }
    }

    /// MCP tool name: `code_callers` (NEED-021)
    #[cfg(feature = "code-index")]
    #[tool(
        description = "Callers of a code symbol: direct and transitive incoming `calls` edges in \
                           the indexed code graph, plus the files affected. Returns matched, \
                           direct_callers, transitive_callers, affected_files; `null` item when the \
                           symbol does not resolve (unknown is not 'no callers')."
    )]
    pub async fn code_callers(&self, Parameters(input): Parameters<CodeCallersInput>) -> String {
        let depth = input.depth.unwrap_or(2).clamp(1, 5);
        let limit = input.limit.unwrap_or(50).clamp(1, 200);
        match self
            .memory
            .code_callers(&input.symbol, input.repo.as_deref(), depth, limit)
            .await
        {
            Ok(Some(rep)) => serde_json::to_string(&rep).unwrap_or_else(|e| serde_json::json!({ "error": e.to_string() }).to_string()),
            Ok(None) => serde_json::json!({ "item": null, "symbol": input.symbol }).to_string(),
            Err(e) => serde_json::json!({ "error": e.to_string() }).to_string(),
        }
    }

    /// MCP tool name: `code_impact` (NEED-021)
    #[cfg(feature = "code-index")]
    #[tool(
        description = "Impact radius of changing a code symbol: the same callers closure as \
                           code_callers with a deeper default (depth 3) and the affected files listed, \
                           answering 'what does touching this symbol break'."
    )]
    pub async fn code_impact(&self, Parameters(input): Parameters<CodeCallersInput>) -> String {
        let depth = input.depth.unwrap_or(3).clamp(1, 5);
        let limit = input.limit.unwrap_or(100).clamp(1, 200);
        match self
            .memory
            .code_callers(&input.symbol, input.repo.as_deref(), depth, limit)
            .await
        {
            Ok(Some(rep)) => serde_json::to_string(&rep).unwrap_or_else(|e| serde_json::json!({ "error": e.to_string() }).to_string()),
            Ok(None) => serde_json::json!({ "item": null, "symbol": input.symbol }).to_string(),
            Err(e) => serde_json::json!({ "error": e.to_string() }).to_string(),
        }
    }

}
