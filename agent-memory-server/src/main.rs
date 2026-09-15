//! Binary entry point for `agent-memory-server`: the REST (`axum`) shell
//! around `agent_memory_core::AgentMemory`. This is wiring only — see
//! `PLAN.md`'s "REST API" section and `ARCHITECTURE.md` §1 (process
//! topology) for the authoritative spec. Almost all logic lives in the
//! `agent-memory-server` library (`src/lib.rs` and its modules) and in
//! `agent-memory-core`; this file just parses config, constructs
//! `AgentMemory`, builds the router, and binds a listener.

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
    tracing::info!(%addr, "agent-memory-server listening");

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
