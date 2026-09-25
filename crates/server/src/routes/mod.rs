//! Route composition for `agent-memory-server`, matching `PLAN.md`'s "REST
//! API" section exactly.

pub mod catalog;
pub mod consolidate;
pub mod health;
pub mod insights;
pub mod items;
pub mod search;
pub mod tags;
pub mod upsert;

use axum::Router;

use crate::state::AppState;

/// Build the full `agent-memory-server` router.
///
/// Routes (base `/v1`, per `PLAN.md`'s "REST API" section):
///
/// - `POST   /v1/memory/{topic}/insights`        — [`insights::store_insight`]
/// - `GET    /v1/memory/{topic}/search`           — [`search::search`]
/// - `GET    /v1/memory/{topic}/catalog`          — [`catalog::catalog`]
/// - `POST   /v1/memory/{topic}/upsert`           — [`upsert::upsert`]
/// - `GET    /v1/memory/{topic}/tag/{tag}`        — [`tags::by_tag`]
/// - `GET    /v1/memory/{topic}/items/*key`       — [`items::get_item`]
/// - `DELETE /v1/memory/{topic}/items/*key`       — [`items::delete_item`]
/// - `POST   /v1/memory/consolidate`              — [`consolidate::trigger_consolidate`]
/// - `GET    /v1/health`                          — [`health::health`]
/// - `POST   /mcp`                                — MCP tool surface
///   (`agent_memory_mcp::build_router`), same `Arc<dyn MemoryService>`
///
/// The [`crate::auth::bearer_auth`] middleware must be layered onto every
/// route above **except** `/v1/health`. This has to be done by building
/// two separate `Router`s — one wrapped in
/// `axum::middleware::from_fn_with_state(state.clone(), crate::auth::bearer_auth)`,
/// one left bare for `/v1/health` — and merging them, rather than
/// special-casing the path inside `bearer_auth` itself. That way
/// `/v1/health` structurally cannot require auth regardless of
/// `state.bearer_token`, matching [`health::health`]'s doc comment.
///
/// ## Key wildcard for item routes
///
/// The `*key` wildcard (rest-of-path) is used for the items routes so that
/// keys containing `/` (e.g. `agent-memory/architecture/three-layer`) are
/// captured verbatim without requiring percent-encoding from callers.
///
/// ## MCP on the same router (spec-01 Phase 2, R8/R9)
///
/// The MCP tool surface (`agent-memory-mcp`'s rmcp `StreamableHttpService`,
/// mounted at `/mcp` by `build_router`) is merged into this router over the
/// **same** `Arc<dyn MemoryService>` the REST handlers use. There is no
/// second listener, no second process, and no way to point the MCP surface
/// at a different store: the MCP router's only memory input is the state's
/// existing `Arc`. MCP tool calls keep authenticating via the same
/// `bearer_token` (checked inside the tools, per PLAN.md's MCP auth rule);
/// the axum bearer-auth middleware continues to cover only the REST routes,
/// and `/v1/health` stays unauthenticated.
pub fn build_router(state: AppState) -> Router {
    use axum::middleware;
    use axum::routing::{get, post};

    // Build authenticated routes first, then add auth middleware.
    // In axum 0.7, routes added before a `.layer()` call receive that layer.
    // Routes added after do NOT receive it.
    //
    // NOTE: axum 0.7 uses matchit 0.7.x which uses `:param` path syntax,
    // NOT `{param}` syntax (that is axum 0.8+ / matchit 0.8+).
    //
    // Adding the health route AFTER the layer ensures it bypasses auth,
    // satisfying the "GET /v1/health — never requires auth" requirement.
    Router::new()
        // Protected routes:
        .route("/v1/memory/:topic/insights", post(insights::store_insight))
        .route("/v1/memory/:topic/search", get(search::search))
        .route("/v1/memory/:topic/catalog", get(catalog::catalog))
        .route("/v1/memory/:topic/upsert", post(upsert::upsert))
        .route("/v1/memory/:topic/tag/:tag", get(tags::by_tag))
        // Item routes use *key wildcard to capture slash-containing keys.
        .route(
            "/v1/memory/:topic/items/*key",
            get(items::get_item).delete(items::delete_item),
        )
        .route(
            "/v1/memory/consolidate",
            post(consolidate::trigger_consolidate),
        )
        // Apply auth middleware to all routes defined above.
        .layer(middleware::from_fn_with_state(
            state.clone(),
            crate::auth::bearer_auth,
        ))
        // Health route added AFTER the layer — NOT protected by auth.
        .route("/v1/health", get(health::health))
        // Provide state to all route handlers.
        .with_state(state.clone())
        // Merge in the MCP tool surface over the SAME Arc<dyn
        // MemoryService> — one process, one store (spec-01 Phase 2 R8/R9).
        // agent_memory_mcp::build_router returns a Router already nesting
        // its service at `/mcp`, so merging composes both surfaces on one
        // listener with no route overlap (REST owns /v1/*, MCP owns /mcp).
        .merge(agent_memory_mcp::build_router(
            state.memory.clone(),
            state.bearer_token.clone(),
        ))
}
