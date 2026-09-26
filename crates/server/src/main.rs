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

    // A SUBCOMMAND IS NOT THE SERVER. Dispatch before anything touches a store,
    // so a `metrics` read cannot create one — the same "refusal precedes the
    // side effect" ordering the data-dir check below protects.
    //
    // `process::exit` carries the subcommand's own exit code: a metrics read that
    // finds an empty series exits 1 (the shell script's behaviour, kept so a
    // caller can tell "nothing to report" from "the report ran").
    if let Some(command) = &config.command {
        match command {
            #[cfg(feature = "entity-graph")]
            agent_memory_server::config::Command::EntityGraph { action } => {
                let code = agent_memory_server::entity_graph_cli::run(action);
                std::process::exit(code);
            }
            agent_memory_server::config::Command::Metrics {
                report,
                append,
                backfill,
                full,
                log,
                state_dir,
            } => {
                // Exactly one mode, enforced by clap's `conflicts_with_all`; this
                // match on the triple is the second guard so a future edit cannot
                // silently make two true and let one win by accident.
                let state = state_dir
                    .clone()
                    .unwrap_or_else(agent_memory_server::metrics_append::default_state_dir);
                let code = match (*report, *append, *backfill) {
                    (true, false, false) => {
                        agent_memory_server::metrics::run_report(log.clone(), *full)
                    }
                    (false, true, false) => agent_memory_server::metrics_append::run_append(
                        &state,
                        &log.clone().unwrap_or_else(
                            agent_memory_server::metrics_append::default_append_log,
                        ),
                    ),
                    (false, false, true) => agent_memory_server::metrics_backfill::run_backfill(
                        &state,
                        &log.clone().unwrap_or_else(
                            agent_memory_server::metrics_append::default_append_log,
                        ),
                    ),
                    _ => {
                        // Unreachable through clap, but a clear message costs
                        // nothing and a wrong default here would be silent.
                        eprintln!(
                            "amem metrics: give exactly one of --report, --append or --backfill\n\
                             usage: amem metrics --report [--full] | amem metrics --append | \
                             amem metrics --backfill"
                        );
                        std::process::exit(2);
                    }
                };
                std::process::exit(code);
            }
        }
    }

    // Serve mode. `--data-dir` is `required = true` and only a subcommand
    // negates that requirement, so its absence here is impossible — and if a
    // future edit made it optional in serve mode, this `expect` would fire
    // loudly rather than silently serving a store chosen by default. The
    // `serve_mode_always_has_a_data_dir` unit test asserts the invariant at
    // parse time so this can never be reached in practice.
    let data_dir = config.data_dir.clone().expect(
        "serve mode always has --data-dir (see ServerConfig::serve_mode_always_has_a_data_dir)",
    );

    // Refuse a relative data dir BEFORE anything touches the filesystem.
    //
    // Order matters and was learned the hard way: this check used to sit after
    // the store was constructed, so the run was rejected but had ALREADY created
    // the redb, the concept-graph JSON and the tantivy index in the junk
    // location. "Refused" must mean "left nothing behind", otherwise the next
    // run of the right command finds a stray empty store and cannot tell it
    // from a real one.
    //
    // Why a refusal rather than the warning that used to live here: the warning
    // still let the empty store be created and the service come up looking
    // healthy — the two-store failure mode (spec-01 P3 / register C14) reached
    // by one keystroke. Observed live on 2026-09-20: a bare `amem` run from a
    // home directory made `~/data` with 0 items and announced "ok".
    if !data_dir.is_absolute() {
        anyhow::bail!(
            "AGENT_MEMORY_DATA_DIR / --data-dir must be an ABSOLUTE path, got {:?}.\n\
             A relative path resolves against the current directory, so it silently \
             creates and serves an EMPTY store — and reports healthy while doing it. \
             Pass an absolute path, e.g.\n  \
             amem --data-dir /home/<you>/.local/share/amem/data/rest\n\
             (the systemd unit sets AGENT_MEMORY_DATA_DIR for the service).",
            data_dir
        );
    }

    // Coerce AgentMemory to Arc<dyn MemoryService> at the construction boundary —
    // every downstream module (routes, handlers) only sees the trait object.
    let memory: Arc<dyn agent_memory_core::MemoryService> =
        Arc::new(construct_memory(&data_dir, &config).await?);

    // R13d: the identity this service announces is DERIVED from the live
    // store — the open `redb` handle's own resolved directory and its live
    // item count — never from config echoed back.
    let store_stats = memory.store_stats().await;

    let state = AppState {
        memory,
        bearer_token: config.bearer_token.clone(),
        entity_graph_enabled: config.entity_graph_enabled,
    };

    let router = routes::build_router(state);

    let addr = format!("{}:{}", config.bind_addr, config.bind_port);
    logging::log_identity(&addr, &store_stats);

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
async fn construct_memory(
    data_dir: &std::path::Path,
    config: &ServerConfig,
) -> anyhow::Result<agent_memory_core::AgentMemory> {
    let memory_config = agent_memory_core::MemoryConfig {
        data_dir: data_dir.to_path_buf(),
        // spec-05: forwarded from the CLI/env so the graph can be switched off
        // without a code change (its only reader is unrouted, so off is free).
        concept_graph_enabled: config.concept_graph_enabled,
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
