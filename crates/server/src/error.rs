//! HTTP-facing error type for `agent-memory-server`.
//!
//! Wraps `agent_memory_core::Error` (every fallible `AgentMemory` call)
//! plus one variant for request-validation failures that never reach
//! `agent-memory-core` at all (e.g. malformed query/body shape). Every
//! route handler in `routes/*.rs` returns `Result<_, ApiError>`.

use axum::response::{IntoResponse, Response};

/// Errors returned by any `agent-memory-server` route handler.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// Propagated from `agent_memory_core::AgentMemory` (storage, vector,
    /// fulltext, embedding, or config-validation failures — see that
    /// crate's `error.rs` for the full variant list).
    #[error("core error: {0}")]
    Core(#[from] agent_memory_core::Error),

    /// Request body/query/path failed validation before ever reaching
    /// `agent_memory_core` (e.g. an empty `topic` path segment, or a
    /// `MemoryScope` JSON payload that parses but is otherwise
    /// nonsensical for this endpoint).
    #[error("bad request: {0}")]
    BadRequest(String),

    /// spec-12 R3: `GET /v1/memory/:topic/graph-context` refuses when
    /// `AGENT_MEMORY_ENTITY_GRAPH` is off. `404`, not `200` with an empty
    /// body — the two must be distinguishable (the route existing but
    /// finding nothing vs. the route being turned off entirely).
    #[cfg(feature = "entity-graph")]
    #[error(
        "the entity-graph route is disabled; set AGENT_MEMORY_ENTITY_GRAPH=true \
         (or --entity-graph true) to enable it"
    )]
    EntityGraphDisabled,
}

impl IntoResponse for ApiError {
    /// Maps this error to an HTTP status code plus a `{"error": "<msg>"}`
    /// JSON body:
    ///
    /// - `Core(agent_memory_core::Error::NotFound(_))` -> `404 Not Found`
    /// - `Core(agent_memory_core::Error::InvalidConfig(_))` |
    ///   `BadRequest(_)` -> `400 Bad Request`
    /// - every other `Core(_)` variant (storage/vector/fulltext/embedding/
    ///   serialization/io failures) -> `500 Internal Server Error`
    fn into_response(self) -> Response {
        use axum::Json;
        use axum::http::StatusCode;

        let status = match &self {
            ApiError::Core(agent_memory_core::Error::NotFound(_)) => StatusCode::NOT_FOUND,
            ApiError::Core(agent_memory_core::Error::InvalidConfig(_)) => StatusCode::BAD_REQUEST,
            ApiError::BadRequest(_) => StatusCode::BAD_REQUEST,
            #[cfg(feature = "entity-graph")]
            ApiError::EntityGraphDisabled => StatusCode::NOT_FOUND,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };

        let body = serde_json::json!({ "error": self.to_string() });
        (status, Json(body)).into_response()
    }
}
