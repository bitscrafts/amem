//! `GET /v1/health` — liveness probe.

use axum::Json;
use serde_json::Value;

/// Handler for `GET /v1/health`.
///
/// Trivial by design — deliberately takes no `State<AppState>` extractor
/// and touches no `AgentMemory`/storage/vector/fulltext backend, so this
/// route can never fail due to those subsystems being unavailable or
/// unconstructed.
///
/// Per `PLAN.md`'s "REST API" section ("`GET /v1/health` — liveness,
/// never requires auth") and [`crate::auth::bearer_auth`]'s doc comment,
/// this route must **never** be layered with the `bearer_auth`
/// middleware. That is enforced structurally by
/// [`crate::routes::build_router`] (which must route `/v1/health` through
/// a bare, unwrapped sub-router), not by any check inside this function.
pub async fn health() -> Json<Value> {
    Json(serde_json::json!({ "status": "ok" }))
}
