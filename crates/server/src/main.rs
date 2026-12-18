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

    // amem.json (NEED-019): fill missing serve flags from the config file (precedence: flag > env
    // > file > default) before clap parses. Subcommands are left untouched; `config` reads it itself.
    let argv = match agent_memory_server::config_file::augment_argv(std::env::args_os().collect()) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("config\tBLOCKED\t{e}");
            std::process::exit(2);
        }
    };
    let config = ServerConfig::parse_from(argv);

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
                let code =
                    agent_memory_server::entity_graph_cli::run(action, config.data_dir.as_deref());
                std::process::exit(code);
            }
            #[cfg(feature = "entity-graph")]
            agent_memory_server::config::Command::Graph {
                action,
                base_url,
                token,
            } => {
                let code = agent_memory_server::graph_cli::run(
                    action,
                    base_url.as_deref(),
                    token.as_deref(),
                );
                std::process::exit(code);
            }
            #[cfg(feature = "code-index")]
            agent_memory_server::config::Command::Index {
                path,
                json,
                repo,
                data_dir,
                base_url,
                token,
                purge,
                exclude,
            } => {
                let code =
                    agent_memory_server::code_cli::run(&agent_memory_server::code_cli::IndexArgs {
                        path,
                        json: *json,
                        repo: repo.as_deref(),
                        data_dir: data_dir.as_deref(),
                        base_url: base_url.as_deref(),
                        token: token.as_deref(),
                        purge: *purge,
                        excludes: exclude,
                    });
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
            agent_memory_server::config::Command::Config { action } => {
                let code = match action {
                    agent_memory_server::config::ConfigAction::Show { json, config } => {
                        agent_memory_server::config_file::run_show(config.as_deref(), *json)
                    }
                    agent_memory_server::config::ConfigAction::Check { config } => {
                        agent_memory_server::config_file::run_check(config.as_deref())
                    }
                };
                std::process::exit(code);
            }
            agent_memory_server::config::Command::Job { action } => {
                let code = match action {
                    agent_memory_server::job::JobAction::Backup {
                        data_dir,
                        backup_root,
                        list,
                        verify,
                        verify_only,
                        url,
                        token,
                    } => {
                        agent_memory_server::job::backup::run(
                            agent_memory_server::job::backup::Args {
                                data_dir: data_dir.clone(),
                                backup_root: backup_root.clone(),
                                list: *list,
                                verify: *verify,
                                verify_only: verify_only.clone(),
                                url: url.clone(),
                                token: token.clone(),
                            },
                        )
                        .await
                    }
                    agent_memory_server::job::JobAction::NoLossGate {
                        data_dir,
                        state_dir,
                    } => {
                        agent_memory_server::job::no_loss_gate::run(
                            agent_memory_server::job::no_loss_gate::Args {
                                data_dir: data_dir.clone(),
                                state_dir: state_dir.clone(),
                            },
                        )
                        .await
                    }
                    agent_memory_server::job::JobAction::ConsolidateHealth {
                        state_dir,
                        baseline,
                    } => agent_memory_server::job::consolidate_health::run(
                        agent_memory_server::job::consolidate_health::Args {
                            state_dir: state_dir.clone(),
                            baseline: *baseline,
                        },
                    ),
                    agent_memory_server::job::JobAction::Canary { url, token, topic } => {
                        agent_memory_server::job::canary::run(
                            agent_memory_server::job::canary::Args {
                                url: url.clone(),
                                token: token.clone(),
                                topic: topic.clone(),
                            },
                        )
                        .await
                    }
                    agent_memory_server::job::JobAction::Compact { url, token } => {
                        agent_memory_server::job::compact::run(
                            agent_memory_server::job::compact::Args {
                                url: url.clone(),
                                token: token.clone(),
                            },
                        )
                        .await
                    }
                    agent_memory_server::job::JobAction::Consolidate {
                        url,
                        token,
                        state_dir,
                    } => {
                        agent_memory_server::job::consolidate::run(
                            agent_memory_server::job::consolidate::Args {
                                url: url.clone(),
                                token: token.clone(),
                                state_dir: state_dir.clone(),
                            },
                        )
                        .await
                    }
                };
                std::process::exit(code);
            }
            agent_memory_server::config::Command::Store { action } => {
                let code = match action {
                    agent_memory_server::config::StoreAction::Rebuild {
                        src,
                        dst,
                        batch_rows,
                        json,
                    } => agent_memory_server::store_cli::run_rebuild(src, dst, *batch_rows, *json),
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
    //
    // Startup phases are logged, and timed, because the expensive part happens here: `construct_memory`
    // rebuilds the semantic index from every persisted vector before the listener exists (measured
    // 2026-12-13: over ten minutes on a 1.6 GB store, with no line in the journal — a legitimate cost that
    // looked exactly like a hung process). A boot that says what it is doing is the difference between
    // "starting" and "dead".
    let boot = std::time::Instant::now();
    tracing::info!(data_dir = %data_dir.display(), "startup: constructing memory — the index rebuild moves to the background (spec-29 R1.1)");
    let (memory_concrete, pending_index) = construct_memory_deferred(&data_dir, &config).await?;
    tracing::info!(
        elapsed_s = boot.elapsed().as_secs(),
        pending_vectors = pending_index.len(),
        "startup: memory constructed (index phase: {})",
        memory_concrete.index_phase().as_str()
    );
    // Two handles on one object: the trait object the routes use, and the concrete one the background task needs to
    // call `rebuild_index` (which is deliberately not part of `MemoryService` — a route has no business rebuilding).
    let memory_owner = Arc::new(memory_concrete);
    let memory: Arc<dyn agent_memory_core::MemoryService> = memory_owner.clone();
    tracing::info!(
        elapsed_s = boot.elapsed().as_secs(),
        "startup: memory constructed"
    );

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
    // F01 (Opus full review 2026-12-16): refuse to serve an unauthenticated API on a non-loopback
    // address. Checked BEFORE the listener is bound; `--insecure-no-auth` is the explicit opt-out.
    let loopback = config
        .bind_addr
        .parse::<std::net::IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or_else(|_| config.bind_addr == "localhost");
    if !loopback && config.bearer_token.is_none() && !config.insecure_no_auth {
        anyhow::bail!(
            "refusing to serve on {addr} without a bearer token: any host on the network could \
             archive, consolidate and purge the store. Set AGENT_MEMORY_BEARER_TOKEN (or \
             --bearer-token), or pass --insecure-no-auth to accept an open API explicitly."
        );
    }
    if !loopback && config.bearer_token.is_none() && config.insecure_no_auth {
        tracing::warn!(bind = %addr, "serving WITHOUT authentication on a non-loopback address (--insecure-no-auth)");
    }
    logging::log_identity(&addr, &store_stats);

    tracing::info!(
        elapsed_s = boot.elapsed().as_secs(),
        "startup: binding the listener"
    );
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!(
        elapsed_s = boot.elapsed().as_secs(),
        "startup: listening — the service can be probed from here on (index phase: {})",
        memory_owner.index_phase().as_str()
    );

    // The rebuild runs HERE: after the listener exists, so `/health` answers and BM25 serves while it builds. If it
    // fails, the service stays up in `building` and says so — a failed index is a degraded service, not a dead one.
    if !pending_index.is_empty() {
        let owner = memory_owner.clone();
        tokio::spawn(async move {
            tracing::info!(
                vectors = pending_index.len(),
                "startup: index rebuild started in the background"
            );
            if let Err(error) = owner.rebuild_index(pending_index).await {
                tracing::error!(error = %error, "startup: index rebuild FAILED — the service stays up, serving BM25 only; /v1/health reports vector_index.phase=building");
            }
        });
    }

    // F06 (Opus full-codebase review 2026-12-16): SIGTERM's default action ended the process
    // without running `Drop` — the tantivy final commit (up to 64 docs / 500 ms of writes) and the
    // usage flush never ran, so every `systemctl restart` lost BM25 documents permanently. Drain
    // in-flight requests, then flush explicitly.
    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    tracing::info!("shutdown: draining done — flushing fulltext and usage before exit");
    if let Err(error) = memory_owner.flush().await {
        tracing::error!(error = %error, "shutdown: flush FAILED");
    } else {
        tracing::info!("shutdown: flush done");
    }

    Ok(())
}

/// Resolves on SIGTERM or SIGINT (F06 graceful shutdown).
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(e) => {
                tracing::warn!(error = %e, "shutdown: cannot install SIGTERM handler");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("shutdown: signal received");
}

/// Build the `AgentMemory` WITHOUT its semantic index rebuild, which the caller runs after the listener is bound
/// (spec-29 R1.1). The returned `PendingIndexRebuild` carries the vectors, and the write journal was opened
/// before they were read, so a write landing while the service starts cannot be lost by the later swap.
async fn construct_memory_deferred(
    data_dir: &std::path::Path,
    config: &ServerConfig,
) -> anyhow::Result<(
    agent_memory_core::AgentMemory,
    agent_memory_core::PendingIndexRebuild,
)> {
    let memory_config = agent_memory_core::MemoryConfig {
        data_dir: data_dir.to_path_buf(),
        concept_graph_enabled: config.concept_graph_enabled,
        ..Default::default()
    };
    let embedder: Box<dyn agent_memory_core::embedder::Embedder> =
        tokio::task::block_in_place(|| {
            agent_memory_core::embedder::FastEmbedEmbedder::default_model()
                .map(|e| Box::new(e) as Box<dyn agent_memory_core::embedder::Embedder>)
        })?;
    let (memory, pending) =
        agent_memory_core::AgentMemory::new_deferring_rebuild(memory_config, embedder).await?;
    Ok((memory, pending))
}
