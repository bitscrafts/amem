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

/// Input for the `code_symbols` tool (NEED-021): name-substring search over code symbols.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CodeSymbolsInput {
    /// Symbol name substring (case-insensitive), e.g. `backup` or `run`.
    pub query: String,
    /// Optional repo name to scope the search (e.g. `amem`).
    #[serde(default)]
    pub repo: Option<String>,
    /// Maximum matches (default 10, bounded).
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Input for the `code_callers` and `code_impact` tools (NEED-021).
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CodeCallersInput {
    /// Symbol name (exact, or short name `::leaf` / `.leaf` suffix resolved within `repo`).
    pub symbol: String,
    /// Optional repo scope.
    #[serde(default)]
    pub repo: Option<String>,
    /// Caller-walk depth: 1 = direct callers only (default 2, max 5).
    #[serde(default)]
    pub depth: Option<u8>,
    /// Maximum callers reported (default 50, max 200).
    #[serde(default)]
    pub limit: Option<usize>,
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
        let tool_router = Self::tool_router_core() + Self::tool_router_extra();
        #[cfg(feature = "entity-graph")]
        let tool_router = tool_router + Self::tool_router_graph();
        #[cfg(feature = "code-index")]
        let tool_router = tool_router + Self::tool_router_code();
        #[cfg(feature = "code-index")]
        let tool_router = tool_router + Self::tool_router_code_query();
        Self {
            memory,
            bearer_token,
            tool_router,
        }
    }

    /// Registered tool names, sorted (test helper: `tools/list` must match the docs).
    #[cfg(test)]
    pub(crate) fn registered_tool_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .tool_router
            .list_all()
            .iter()
            .map(|t| t.name.to_string())
            .collect();
        names.sort();
        names
    }
}
