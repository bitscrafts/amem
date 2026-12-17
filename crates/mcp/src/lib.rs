//! Library target for `agent-memory-mcp`.
//!
//! Since spec-01 Phase 2 this crate is library-only: the standalone MCP
//! binary was removed and the single `amem` binary (`agent-memory-server`)
//! mounts the router built here at `/mcp` over its own `Arc<dyn
//! MemoryService>` — one process, one store (R8/R9/R10).
//!
//! Exposes the public modules so integration tests (under `tests/`) and the
//! amem server can import `AgentMemoryTools` and its input types directly,
//! plus [`build_router`] — the single place where the rmcp
//! `StreamableHttpService` transport is configured. Both the server's route
//! composition and the HTTP-level smoke tests use it, so tests exercise the
//! exact production transport configuration.

pub mod config;
pub mod tools;

use std::sync::Arc;

use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager,
};

use crate::tools::AgentMemoryTools;

/// Build the axum router serving the MCP Streamable HTTP endpoint at `/mcp`.
///
/// This is the single construction point for the rmcp transport, shared by
/// the binary (`main.rs`) and the integration tests so both see identical
/// transport behavior.
///
/// ## Stateless transport (the only mode)
///
/// This server is a pure request/response tool server (5 tools, no
/// server-initiated messages), so MCP sessions are unnecessary and actively
/// harmful: rmcp's `LocalSessionManager` reaps idle sessions after a default
/// 5-minute keep-alive and loses all sessions on restart, causing clients to
/// receive "Not Found: Session not found". The service therefore runs with:
///
/// - `stateful_mode: false` — no `Mcp-Session-Id` is issued or required;
///   every POST is self-contained. [`NeverSessionManager`] backs the
///   (unused) session type parameter.
/// - `json_response: true` — responses are direct `application/json`
///   instead of SSE framing, per the MCP Streamable HTTP spec (2025-06-18).
///
/// Allowed-host validation is disabled because the service is reached as
/// `http://host:7421` over the tailnet (the rmcp default only permits
/// loopback hosts — see `StreamableHttpServerConfig::allowed_hosts`).
pub fn build_router(
    memory: Arc<dyn agent_memory_core::MemoryService>,
    bearer_token: Option<String>,
) -> axum::Router {
    // The StreamableHttpService::new factory closure is called once per
    // request in stateless mode, so AgentMemoryTools must be cheaply
    // clonable — it is, since memory is behind an Arc.
    let service: StreamableHttpService<AgentMemoryTools, NeverSessionManager> =
        StreamableHttpService::new(
            move || Ok(AgentMemoryTools::new(memory.clone(), bearer_token.clone())),
            Arc::new(NeverSessionManager::default()),
            // rmcp 2.2.0 marks StreamableHttpServerConfig #[non_exhaustive],
            // so it must be built via the with_* builder methods.
            StreamableHttpServerConfig::default()
                .with_stateful_mode(false)
                .with_json_response(true)
                // F01 (Opus full review 2026-12-16): allowed-host validation was disabled, which
                // turned off rmcp's DNS-rebinding defence. Loopback hosts are allowed by default;
                // extra reachable names come from `AGENT_MEMORY_ALLOWED_HOSTS` (comma separated,
                // e.g. "192.0.2.10,host") — configuration, not a hardcoded address.
                .with_allowed_hosts(allowed_hosts()),
        );

    // Mount the MCP service at `/mcp` following the convention used in rmcp's
    // own integration tests (tests/test_streamable_http_connection_reuse.rs).
    axum::Router::new().nest_service("/mcp", service)
}

/// Config-file override for the allowed hosts (`amem.json` `allowed_hosts`); the environment
/// variable `AGENT_MEMORY_ALLOWED_HOSTS` keeps precedence when set.
static HOSTS_OVERRIDE: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

/// Set the allowed-host override (call once at startup, before the router is built).
pub fn set_allowed_hosts_override(hosts: Vec<String>) {
    let _ = HOSTS_OVERRIDE.set(hosts);
}

/// Hosts accepted in the `Host` header by the MCP transport (DNS-rebinding guard). Loopback is
/// always allowed; `AGENT_MEMORY_ALLOWED_HOSTS` (or the config-file override) adds more.
fn allowed_hosts() -> Vec<String> {
    let mut hosts: Vec<String> = vec![
        "localhost".into(),
        "127.0.0.1".into(),
        "::1".into(),
        "[::1]".into(),
    ];
    let extra: Vec<String> = match std::env::var("AGENT_MEMORY_ALLOWED_HOSTS") {
        Ok(v) => v.split(',').map(|h| h.trim().to_string()).collect(),
        Err(_) => HOSTS_OVERRIDE.get().cloned().unwrap_or_default(),
    };
    for h in extra {
        if !h.is_empty() && !hosts.iter().any(|x| x == &h) {
            hosts.push(h);
        }
    }
    hosts
}
