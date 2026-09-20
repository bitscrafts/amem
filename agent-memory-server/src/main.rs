//! Binary entry point for `amem` (crate `agent-memory-server`): the single
//! process of spec-01 Phase 2. One listener serves BOTH the REST (`axum`,
//! `/v1/*`) routes and the MCP tool surface (rmcp, `/mcp`) over ONE
//! `Arc<dyn MemoryService>` and ONE store — the router merge happens in
//! `routes::build_router`. This file is wiring only: it parses config,
//! constructs `AgentMemory`, builds the merged router, and binds the one
//! listener. (The former standalone `agent-memory-mcp` binary — second
//! process, port 7421, separate redb — was removed with its mode fork.)

use std::sync::Arc;

use clap::Parser;

use agent_memory_server::config::ServerConfig;
use agent_memory_server::routes;
use agent_memory_server::state::AppState;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();

    let config = ServerConfig::parse();
    // Coerce AgentMemory to Arc<dyn MemoryService> at the construction boundary —
    // every downstream module (routes, handlers) only sees the trait object.
    let memory: Arc<dyn agent_memory_core::MemoryService> =
        Arc::new(construct_memory(&config).await?);

    let state = AppState {
        memory,
        bearer_token: config.bearer_token.clone(),
    };

    let router = routes::build_router(state);

    let addr = format!("{}:{}", config.bind_addr, config.bind_port);
    tracing::info!(
        %addr,
        "amem listening (one listener: REST /v1/* + MCP /mcp over one store)"
    );

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    axum::serve(listener, router).await?;

    Ok(())
}

/// Construct the [`agent_memory_core::AgentMemory`] this server wraps,
/// from `config`.
///
/// Sketch (see the `TODO(deps)` note in `Cargo.toml`): build an
/// `agent_memory_core::MemoryConfig { data_dir: config.data_dir.clone(),
/// ..Default::default() }`, a `Box<dyn agent_memory_core::embedder::Embedder>`
/// (production: `FastEmbedEmbedder::new(..)`, which requires enabling the
/// `fastembed-onnx` feature on this crate's `agent-memory-core` dependency
/// — currently not enabled; `MockEmbedder` is an acceptable interim
/// stand-in for local/dev use), then
/// `agent_memory_core::AgentMemory::new(memory_config, embedder).await?`.
async fn construct_memory(config: &ServerConfig) -> anyhow::Result<agent_memory_core::AgentMemory> {
    let memory_config = agent_memory_core::MemoryConfig {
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
    let memory = agent_memory_core::AgentMemory::new(memory_config, embedder).await?;
    Ok(memory)
}
