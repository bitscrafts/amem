//! `GET /v1/memory/{topic}/search?q=&k=` — hybrid RRF search.

use axum::Json;
use axum::extract::{Path, Query, State};
use serde::{Deserialize, Serialize};

use crate::error::ApiError;
use crate::state::AppState;

/// Query parameters for `GET /v1/memory/{topic}/search`.
#[derive(Debug, Deserialize)]
pub struct SearchQuery {
    /// Free-text query, embedded and run through BM25 — see
    /// `agent_memory_core::AgentMemory::retrieve_semantic`.
    pub q: String,
    /// Number of results to return. A reasonable default (e.g. `10`) is
    /// applied by the handler when omitted.
    pub k: Option<usize>,
    /// Optional type filter: when present, restricts results to items
    /// with the `type:{value}` tag. See `agent_memory_core::types::type_tag`.
    /// Renamed to avoid conflict with Rust keyword `type`.
    #[serde(rename = "type")]
    pub type_filter: Option<String>,
    /// DEF-053: default false — telemetry rows (`workspace/activity/*`) are excluded from the
    /// ranking; `include_telemetry=1` brings them back for callers that want the ledger.
    #[serde(default, deserialize_with = "de_bool_flag")]
    pub include_telemetry: bool,
}

/// A single scored search result — `PLAN.md`'s "REST API" section: "search
/// response includes `score` per item".
#[derive(Debug, Serialize)]
pub struct ScoredItem {
    /// The stored item.
    #[serde(flatten)]
    pub item: agent_memory_core::MemoryItem,
    /// Final fused (Reciprocal Rank Fusion + temporal decay) relevance
    /// score — see `agent_memory_core::AgentMemory::retrieve_semantic`.
    pub score: f64,
}

/// Response body for `GET /v1/memory/{topic}/search`.
#[derive(Debug, Serialize)]
pub struct SearchResponse {
    /// Ranked results, highest score first.
    pub results: Vec<ScoredItem>,
}

/// Handler for `GET /v1/memory/{topic}/search`.
///
/// Optionally filters by type when `type` query parameter is present.
/// Delegates to `search_with_type`, which degrades to plain semantic search
/// when no type filter is specified.
pub async fn search(
    State(state): State<AppState>,
    Path(topic): Path<String>,
    Query(params): Query<SearchQuery>,
) -> Result<Json<SearchResponse>, ApiError> {
    let results = state
        .memory
        .search_with_type_with(
            &params.q,
            &topic,
            crate::routes::bounded_k("k", params.k, 10)?,
            params.type_filter,
            params.include_telemetry,
        )
        .await?;
    let scored: Vec<ScoredItem> = results
        .into_iter()
        .map(|(item, score)| ScoredItem { item, score })
        .collect();
    Ok(Json(SearchResponse { results: scored }))
}

/// Accept `1`, `true`, `yes` (and `0`/`false`/`no`) for a query-string boolean; serde's default
/// bool only accepts `true`/`false`, so `?include_telemetry=1` was a 400 (measured 2026-12-18).
fn de_bool_flag<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    let s = Option::<String>::deserialize(d)?;
    Ok(s.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Deserialize)]
    struct Flag {
        #[serde(default, deserialize_with = "de_bool_flag")]
        include_telemetry: bool,
    }

    #[test]
    fn include_telemetry_flag_accepts_one_true_and_absent_defaults_false() {
        let one: Flag =
            serde_json::from_value(serde_json::json!({"include_telemetry":"1"})).unwrap();
        assert!(one.include_telemetry);
        let tr: Flag =
            serde_json::from_value(serde_json::json!({"include_telemetry":"true"})).unwrap();
        assert!(tr.include_telemetry);
        let yes: Flag =
            serde_json::from_value(serde_json::json!({"include_telemetry":"yes"})).unwrap();
        assert!(yes.include_telemetry);
        let zero: Flag =
            serde_json::from_value(serde_json::json!({"include_telemetry":"0"})).unwrap();
        assert!(!zero.include_telemetry);
        let absent: Flag = serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(!absent.include_telemetry);
    }
}
