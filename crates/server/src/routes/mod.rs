//! Route composition for `agent-memory-server`, matching `PLAN.md`'s "REST
//! API" section exactly.

pub mod catalog;
#[cfg(feature = "entity-graph")]
#[cfg(feature = "code-index")]
mod code;
pub mod consolidate;
#[cfg(feature = "entity-graph")]
pub mod graph_context;
#[cfg(feature = "entity-graph")]
pub mod graph_lane;
#[cfg(feature = "entity-graph")]
mod graph_navigation;
pub mod health;
pub mod health_maintenance;
pub mod insights;
pub mod items;
pub mod related;
pub mod search;
pub mod store;
pub mod tags;
pub mod upsert;

use axum::Router;

use crate::state::AppState;

/// Upper bound for a client-supplied `k` (Opus full review 2026-12-16, F04): `k * 3` feeds tantivy's
/// `TopDocs::with_limit`, which pre-allocates `2 * k` entries, and the HNSW `ef` — `?k=1e9` asks
/// for multi-GB allocations, and a failed allocation aborts the process, not the request. Hooks use
/// k = 6-10, so nothing legitimate changes.
pub const MAX_K: usize = 200;

/// Validate a client-supplied `k` (`default` when omitted): must be in `1..=MAX_K`, else 400.
pub fn bounded_k(
    what: &str,
    k: Option<usize>,
    default: usize,
) -> Result<usize, crate::error::ApiError> {
    let k = k.unwrap_or(default);
    if !(1..=MAX_K).contains(&k) {
        return Err(crate::error::ApiError::BadRequest(format!(
            "{what} must be between 1 and {MAX_K}, got {k}"
        )));
    }
    Ok(k)
}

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
/// - `GET    /v1/memory/{topic}/graph-context`    — [`graph_context::graph_context`]
///   (spec-12; compiled only with the `entity-graph` feature, and gated at
///   runtime by [`crate::state::AppState::entity_graph_enabled`], default
///   off — see [`maybe_register_graph_context_route`])
/// - `GET    /v1/memory/{topic}/graph-lane`        — [`graph_lane::graph_lane`]
///   (spec-24; same feature gate and runtime flag as `graph-context` — see
///   [`maybe_register_graph_lane_route`]. A separate surface from `search`:
///   returns ITEMS the graph's entities were extracted from, never touches
///   the search/BM25/vector path.)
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
    let router = Router::new()
        // Protected routes:
        .route("/v1/memory/:topic/insights", post(insights::store_insight))
        .route("/v1/memory/:topic/search", get(search::search))
        .route("/v1/memory/:topic/related", get(related::related))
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
        .route("/v1/store/compact", post(store::store_compact))
        .route("/v1/store/export", post(store::store_export));

    // spec-12: registered BEFORE the auth layer below, same as every other
    // protected route — a no-op in a build without the `entity-graph`
    // feature (see the two `maybe_register_graph_context_route` definitions).
    let router = maybe_register_graph_context_route(router);
    // spec-24: same pattern, same feature gate, same runtime flag.
    let router = maybe_register_graph_lane_route(router);
    let router = maybe_register_graph_navigation_routes(router);
    let router = maybe_register_code_routes(router);

    // One auth surface (Opus full review 2026-12-16, F01): the REST routes and the MCP router are
    // merged first and the SAME bearer middleware is layered over both. The MCP tools are built
    // with no per-tool token (the seven private copies of the check were the drift); `/mcp` is
    // covered by this layer like every other route.
    let protected = router
        .with_state(state.clone())
        // The MCP tool surface over the SAME Arc<dyn MemoryService> — one process, one store
        // (spec-01 Phase 2 R8/R9): `build_router` nests its service at `/mcp`.
        .merge(agent_memory_mcp::build_router(state.memory.clone(), None))
        // Apply auth middleware to every route above, REST and MCP alike.
        .layer(middleware::from_fn_with_state(
            state.clone(),
            crate::auth::bearer_auth,
        ))
        .layer(middleware::from_fn(no_track_middleware));
    // Health is a separate router merged AFTER the layer — structurally never authenticated.
    Router::new()
        .route("/v1/health", get(health::health))
        .with_state(state)
        .merge(protected)
}

/// Compile-time seam for spec-12's route: with the `entity-graph` feature,
/// register the real route; without it, this is a no-op that returns
/// `router` unchanged — the route does not exist at all in a default build
/// (N1: no new default-on behaviour, no new dependency). The runtime
/// `AGENT_MEMORY_ENTITY_GRAPH` flag (checked inside the handler itself) is a
/// separate, second gate: a build WITH the feature still refuses the route
/// with `404` until the flag is turned on.
#[cfg(feature = "entity-graph")]
fn maybe_register_graph_context_route(router: Router<AppState>) -> Router<AppState> {
    use axum::routing::get;
    router.route(
        "/v1/memory/:topic/graph-context",
        get(graph_context::graph_context),
    )
}

#[cfg(not(feature = "entity-graph"))]
fn maybe_register_graph_context_route(router: Router<AppState>) -> Router<AppState> {
    router
}

/// spec-24: same compile-time seam as [`maybe_register_graph_context_route`],
/// for `GET /v1/memory/:topic/graph-lane`.
#[cfg(feature = "entity-graph")]
fn maybe_register_graph_lane_route(router: Router<AppState>) -> Router<AppState> {
    use axum::routing::get;
    router.route("/v1/memory/:topic/graph-lane", get(graph_lane::graph_lane))
}

#[cfg(not(feature = "entity-graph"))]
fn maybe_register_graph_lane_route(router: Router<AppState>) -> Router<AppState> {
    router
}

/// spec-31: the navigation surfaces — a node by name, a path between nodes, the topics the graph holds.
///
/// Registered by the same compile-time seam as the other graph routes: without the `entity-graph` feature the paths do
/// not exist at all, which is what makes a 404 here mean "not compiled in" rather than "no data".
#[cfg(feature = "entity-graph")]
fn maybe_register_graph_navigation_routes(router: Router<AppState>) -> Router<AppState> {
    use axum::routing::get;
    router
        .route("/v1/graph/node/:name", get(graph_navigation::graph_node))
        .route("/v1/graph/path", get(graph_navigation::graph_path))
        .route("/v1/graph/topics", get(graph_navigation::graph_topics))
        .route("/v1/graph/stats", get(graph_navigation::graph_stats))
}

#[cfg(not(feature = "entity-graph"))]
fn maybe_register_graph_navigation_routes(router: Router<AppState>) -> Router<AppState> {
    router
}

/// spec-33 (F4): the code-index ingestion surface. Same compile-time seam as the graph routes.
#[cfg(feature = "code-index")]
fn maybe_register_code_routes(router: Router<AppState>) -> Router<AppState> {
    use axum::extract::DefaultBodyLimit;
    use axum::routing::{delete, get, post};
    // A first index of a 316-file repo sends ALL its facts in one POST and exceeds axum's 2 MiB default
    // (measured 2026-12-15: `413 Payload Too Large` on demo-repo). 64 MiB is a bounded ceiling well above what a
    // repo of that size sends; the route is behind the same bearer auth as every other /v1 route.
    router.merge(
        Router::new()
            .route("/v1/code/:repo/files", get(code::code_files))
            .route("/v1/code/:repo", delete(code::code_purge))
            .route("/v1/code/:repo/facts", post(code::code_apply))
            .route("/v1/code/:repo/impact", get(code::code_impact))
            .layer(DefaultBodyLimit::max(64 * 1024 * 1024)),
    )
}

#[cfg(not(feature = "code-index"))]
fn maybe_register_code_routes(router: Router<AppState>) -> Router<AppState> {
    router
}

/// `X-Amem-No-Track: 1` (or `true`) scopes the request with usage tracking suppressed, so an
/// evaluation run can measure retrieval without moving the decay clock it observes
/// (Opus context-quality review 2026-12-17, D3; `agent_memory_core::tracking`).
async fn no_track_middleware(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let off = req
        .headers()
        .get("x-amem-no-track")
        .and_then(|v| v.to_str().ok())
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
    if off == Some(true) {
        agent_memory_core::tracking::scope_no_track(next.run(req)).await
    } else {
        next.run(req).await
    }
}
