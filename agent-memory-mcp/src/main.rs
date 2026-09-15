//! Binary entry point for `agent-memory-mcp`: the rmcp Streamable HTTP MCP
//! shell around `agent_memory_core::AgentMemory`. This is wiring only — see
//! `PLAN.md`'s "MCP server" section and `ARCHITECTURE.md` §1 (process
//! topology) for the authoritative spec. All logic lives in `tools.rs` (MCP
//! tool definitions) and `agent-memory-core`; this file just parses config,
//! constructs `AgentMemory` (or an `AgentMemoryClient` in proxy mode), builds
//! the `AgentMemoryTools` handler, wraps it in an rmcp
//! `StreamableHttpService`, and serves it via axum.
//!
//! ## Proxy mode vs local mode
//!
//! When the environment variable `AGENT_MEMORY_REST_URL` is set at startup,
//! the MCP server operates in **proxy mode**: every tool invocation is
//! forwarded to the REST service at that URL via `AgentMemoryClient`.  Both
//! services then share a single redb database (owned by the REST service),
//! meaning MCP writes are immediately visible to REST searches and to the
//! nightly consolidation cron.
//!
//! When `AGENT_MEMORY_REST_URL` is **not** set, the MCP server operates in
//! **local mode**: it opens its own redb database at `AGENT_MEMORY_DATA_DIR`
//! (default `./data`).  This is the original behaviour and is preserved for
//! single-process deployments.

use std::sync::Arc;

use clap::Parser;

use agent_memory_mcp::{build_router, config::McpConfig};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();

    let config = McpConfig::parse();

    // Select memory backend: proxy through REST when AGENT_MEMORY_REST_URL is
    // set, otherwise open a local redb database.
    //
    // This is the single construction boundary — AgentMemoryTools and every
    // tool handler only ever see Arc<dyn MemoryService>, never the concrete type.
    let memory: Arc<dyn agent_memory_core::MemoryService> =
        match std::env::var("AGENT_MEMORY_REST_URL") {
            Ok(url) => {
                // Proxy mode: forward all operations through the REST API.
                // Bearer token (if any) is read from the same env var used by
                // the REST server so a single secret covers both services.
                let bearer_token = std::env::var("AGENT_MEMORY_BEARER_TOKEN").ok();
                tracing::info!(
                    rest_url = %url,
                    auth = bearer_token.is_some(),
                    "agent-memory-mcp proxying all operations to REST service"
                );
                Arc::new(agent_memory_core::AgentMemoryClient::new(url, bearer_token))
            }
            Err(_) => {
                // Local mode: open an embedded redb database.
                tracing::info!(
                    data_dir = %config.data_dir.display(),
                    "agent-memory-mcp using local redb database"
                );
                Arc::new(construct_local_memory(&config).await?)
            }
        };

    // Transport wiring (stateless Streamable HTTP at /mcp) lives in
    // `agent_memory_mcp::build_router` so integration tests exercise the
    // exact production configuration.
    let router = build_router(memory, config.bearer_token.clone());

    let addr = format!("{}:{}", config.bind_addr, config.bind_port);
    tracing::info!(%addr, "agent-memory-mcp listening (Streamable HTTP)");

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    axum::serve(listener, router).await?;

    Ok(())
}

/// Construct a local [`agent_memory_core::AgentMemory`] backed by a redb
/// database at `config.data_dir`.  Used in local mode only (when
/// `AGENT_MEMORY_REST_URL` is not set).
async fn construct_local_memory(
    config: &McpConfig,
) -> anyhow::Result<agent_memory_core::AgentMemory> {
    let memory_config = agent_memory_core::config::MemoryConfig {
        data_dir: config.data_dir.clone(),
        ..Default::default()
    };
    // Load AllMiniLML6V2 (384-dim) via fastembed-onnx.  try_new is a blocking
    // call (ONNX session init + model download on first run) so we bridge it
    // via block_in_place.
    let embedder: Box<dyn agent_memory_core::embedder::Embedder> =
        tokio::task::block_in_place(|| {
            agent_memory_core::embedder::FastEmbedEmbedder::default_model()
                .map(|e| Box::new(e) as Box<dyn agent_memory_core::embedder::Embedder>)
        })?;
    Ok(agent_memory_core::AgentMemory::new(memory_config, embedder).await?)
}
