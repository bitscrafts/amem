//! `POST /v1/store/compact` — explicit operator-triggered redb compaction (DEF-054).

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use crate::state::AppState;

/// Compact the live store in place and report before/after sizes. 503 with a plain-text reason
/// when the store is busy (an operation or read transaction is open) — never a panic.
pub async fn store_compact(State(state): State<AppState>) -> Response {
    match state.memory.compact_store().await {
        Ok(outcome) => Json(outcome).into_response(),
        Err(reason) => (StatusCode::SERVICE_UNAVAILABLE, reason).into_response(),
    }
}
