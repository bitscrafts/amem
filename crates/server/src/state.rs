//! Shared application state threaded through every axum handler via
//! `axum::extract::State<AppState>`.
//!
//! `memory` is stored as `Arc<dyn MemoryService>` — never as the concrete
//! `AgentMemory` type. This follows the same seam discipline as
//! `VectorBackend` and `Embedder` in `agent-memory-core`: handlers are
//! decoupled from the storage implementation and can be tested against
//! any mock that implements `MemoryService`.

use std::sync::Arc;

use agent_memory_core::MemoryService;

/// Application state shared across all `agent-memory-server` routes.
///
/// Cheaply [`Clone`]-able (an [`Arc`] clone, plus an `Option<String>`
/// clone) since axum extracts/clones `State<AppState>` once per handler
/// invocation.
#[derive(Clone)]
pub struct AppState {
    /// The memory service every route handler delegates to.
    /// Constructed once in `main.rs` as `Arc<AgentMemory>` (coerced to
    /// `Arc<dyn MemoryService>`) and shared across all requests.
    /// Tests substitute any type implementing `MemoryService`.
    pub memory: Arc<dyn MemoryService>,

    /// Optional bearer token checked by [`crate::auth::bearer_auth`].
    /// `None` disables authentication entirely for every route except
    /// `GET /v1/health`, which never requires auth regardless of this
    /// field's value (see `auth.rs`'s doc comment and
    /// `routes::build_router`'s router-level enforcement of that rule).
    pub bearer_token: Option<String>,

    /// spec-12: whether `GET /v1/memory/:topic/graph-context` is reachable.
    /// Default `false` (`ServerConfig::entity_graph_enabled`). Present in
    /// every build, not just ones compiled with the `entity-graph` feature —
    /// `GET /v1/health` always reports it (see `routes::health::health`), so
    /// an operator can see the flag's state even in a build where it has no
    /// route to gate.
    pub entity_graph_enabled: bool,
}
