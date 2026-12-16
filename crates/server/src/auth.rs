//! Bearer-token authentication middleware.
//!
//! Intended to be layered via
//! `axum::middleware::from_fn_with_state(state.clone(), bearer_auth)` onto
//! every route **except** `GET /v1/health` — see
//! [`crate::routes::build_router`]'s doc comment for exactly how that
//! exemption is wired at the router level (two separate `Router`s merged
//! together, one with this layer, one without). This function
//! deliberately does **not** special-case any request path internally;
//! the router, not this middleware, is responsible for `/v1/health`
//! structurally never passing through it.

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::Response;

use crate::state::AppState;

/// Checks the `Authorization: Bearer <token>` request header against
/// `state.bearer_token`.
///
/// - When `state.bearer_token` is `None`, authentication is disabled
///   entirely: every request passes through unconditionally.
/// - When `state.bearer_token` is `Some(expected)`, the request must carry
///   an `Authorization: Bearer <expected>` header exactly, or this
///   middleware short-circuits the request with `401 Unauthorized`
///   (without calling `next`).
pub async fn bearer_auth(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    // If no bearer token configured, all requests pass through.
    let Some(expected) = &state.bearer_token else {
        return Ok(next.run(req).await);
    };

    // Extract the Authorization header value.
    let auth_header = req
        .headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());

    let token = match auth_header {
        Some(h) if h.starts_with("Bearer ") => &h["Bearer ".len()..],
        _ => return Err(StatusCode::UNAUTHORIZED),
    };

    // Constant-time comparison (F16b, Opus full review 2026-12-16): `token != expected` returned
    // early on the first differing byte.
    if !constant_time_eq(token.as_bytes(), expected.as_bytes()) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(next.run(req).await)
}

/// Compare two byte slices without short-circuiting on the first difference (length is compared
/// first, which leaks only the length). Used for the bearer token check.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}
