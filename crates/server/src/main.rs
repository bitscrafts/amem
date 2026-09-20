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
use agent_memory_server::logging;
use agent_memory_server::routes;
use agent_memory_server::state::AppState;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // `--version` / `-V` is handled BEFORE tracing and before any config or
    // store work: asking a binary what it is must not require a data
    // directory, a listener, or a logger. (It also means the answer cannot be
    // perturbed by a bad config file.)
    //
    // Output is tab-separated `key<TAB>value` fields, one per line (user
    // directives 2026-09-20: *"well written jsonl on the screen is a must"* ·
    // *"tabbed fields"* · *"all output must be model parsable"*). That reads as
    // an aligned column on screen and needs no quoting rules to parse.
    //
    // The fields come from the SAME `identity_json` object that `/v1/health`
    // embeds under `build`, so the CLI and the HTTP surface cannot drift apart.
    // `--json` is available for a caller that wants the JSON object verbatim.
    if std::env::args().any(|a| a == "--version" || a == "-V") {
        let want_json = std::env::args().any(|a| a == "--json");
        if want_json {
            println!("{}", agent_memory_server::identity::identity_jsonl());
        } else {
            print!("{}", agent_memory_server::identity::identity_fields());
        }
        return Ok(());
    }

    logging::init_tracing();

    let config = ServerConfig::parse();
    // Coerce AgentMemory to Arc<dyn MemoryService> at the construction boundary —
    // every downstream module (routes, handlers) only sees the trait object.
    let memory: Arc<dyn agent_memory_core::MemoryService> =
        Arc::new(construct_memory(&config).await?);

    // R13d: the identity this service announces is DERIVED from the live
    // store — the open `redb` handle's own resolved directory and its live
    // item count — never from config echoed back.
    let store_stats = memory.store_stats().await;

    let state = AppState {
        memory,
        bearer_token: config.bearer_token.clone(),
    };

    let router = routes::build_router(state);

    let addr = format!("{}:{}", config.bind_addr, config.bind_port);
    logging::log_identity(&addr, &store_stats);

    // Install-time / use-time hazard (spec-01 Phase 2 install caveats): the
    // `--data-dir` default is RELATIVE ("./data"). Running this binary by hand
    // from an arbitrary directory therefore creates and serves an EMPTY store
    // *there*, and it looks completely healthy — the same failure shape as the
    // two-store defect this phase removed. The reported `store.data_dir` makes
    // it visible, but only to someone who looks. Say it out loud instead.
    //
    // Warn (never refuse): a relative path is legitimate for a throwaway
    // development run, and the systemd unit always sets an absolute one.
    if !config.data_dir.is_absolute() {
        tracing::warn!(
            data_dir = %config.data_dir.display(),
            resolved = %store_stats
                .as_ref()
                .ok()
                .and_then(|s| s.data_dir.clone())
                .unwrap_or_else(|| "<unresolved>".to_string()),
            "AGENT_MEMORY_DATA_DIR is RELATIVE — this store is at a location that \
             depends on the current directory. If you expected the production store, \
             you are serving an EMPTY one and this service will look healthy. Pass an \
             absolute path."
        );
    }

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
