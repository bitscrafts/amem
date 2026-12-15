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

    /// spec-31: an addressed thing does not exist — a named entity absent from the graph. Distinct from
    /// `BadRequest` (the request was well formed) and from a route being disabled: the caller asked a fair question
    /// and the answer is "not here", with the remedy in the message.
    #[error("not found: {0}")]
    NotFound(String),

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
            ApiError::NotFound(_) => StatusCode::NOT_FOUND,
            #[cfg(feature = "entity-graph")]
            ApiError::EntityGraphDisabled => StatusCode::NOT_FOUND,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };

        // spec-14 R1: a 500 (or any ≥500) used to leave no server-side record
        // at all — the nightly consolidation failed twice with only a
        // deleted-by-the-caller response body as evidence. Log here, once,
        // inside the single place every route's error already funnels
        // through, so the record exists independent of the caller keeping
        // the body. Deliberately status-gated (not unconditional): the
        // R1-CONTROL test asserts client errors (4xx) log nothing.
        if status.is_server_error() {
            tracing::error!(status = status.as_u16(), error = %self, "amem API error response");
        }

        let body = serde_json::json!({ "error": self.to_string() });
        (status, Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use axum::http::StatusCode;
    use std::sync::{Arc, Mutex};

    /// `io::Write` sink appending into a shared buffer — lets a test
    /// subscriber capture what `into_response` would log. Mirrors the
    /// helper in `logging.rs`, kept local since that one is private to its
    /// own module.
    #[derive(Clone)]
    struct SharedSink(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for SharedSink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Run `emit` under a `fmt` subscriber capturing ERROR-level events into
    /// a buffer; returns whatever `emit` returns plus the captured text.
    fn captured<T>(emit: impl FnOnce() -> T) -> (T, String) {
        let buffer: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = buffer.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::new("error"))
            .with_ansi(false)
            .with_writer(move || SharedSink(sink.clone()))
            .finish();
        let result = tracing::subscriber::with_default(subscriber, emit);
        let text =
            String::from_utf8(buffer.lock().unwrap().clone()).expect("captured log is UTF-8");
        (result, text)
    }

    fn server_error() -> ApiError {
        ApiError::Core(agent_memory_core::Error::Vector(
            "spec-14 probe: vector backend unavailable".to_string(),
        ))
    }

    /// R1 acceptance test: a 500-mapping error still returns 500, and
    /// `into_response` emits exactly one ERROR event containing the error
    /// text — the diagnostic spec-14 exists to stop losing.
    #[test]
    fn error_into_response_logs_server_errors_and_keeps_the_status() {
        let error = server_error();
        let expected_text = error.to_string();
        let (response, log) = captured(|| error.into_response());

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            log.matches("amem API error response").count(),
            1,
            "expected exactly one error event, got log: {log}"
        );
        assert!(
            log.contains(&expected_text),
            "logged event missing the error text {expected_text:?}: {log}"
        );
    }

    /// R1-CONTROL: a client error (4xx) must log nothing. This is what
    /// catches the naive "log unconditionally" or "log outside the status
    /// gate" implementation the spec warns about.
    #[test]
    fn error_into_response_does_not_log_client_errors() {
        let error = ApiError::BadRequest("spec-14 probe: bad request".to_string());
        let (response, log) = captured(|| error.into_response());

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(log.is_empty(), "client error unexpectedly logged: {log}");
    }

    /// R1-CONTROL: the JSON body shape (`{"error": …}`) is unchanged by
    /// adding the log line — N1 (response shape untouched).
    #[tokio::test]
    async fn error_into_response_body_is_unchanged() {
        let error = server_error();
        let expected_text = error.to_string();
        let response = error.into_response();

        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("response body readable");
        let value: serde_json::Value =
            serde_json::from_slice(&bytes).expect("response body is JSON");

        assert_eq!(value, serde_json::json!({ "error": expected_text }));
    }
}
