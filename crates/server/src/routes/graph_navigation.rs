//! Navigation routes over the entity graph (spec-31).
//!
//! The graph could already answer a *query* — `graph-context` returns a subgraph and the `pre_llm_call` hook injects it.
//! These three routes make it **addressable**, which is a different capability:
//!
//! ```text
//! GET /v1/graph/node/:name?depth=1&limit=50   a node and its neighbourhood, by name
//! GET /v1/graph/path?from=&to=&max_hops=3     shortest path between two entities
//! GET /v1/graph/topics                        the topics the graph holds, with counts
//! ```
//!
//! Three answer shapes are deliberate:
//! - an entity that does not exist is **404**; an entity that exists with no relations is **200 with an empty list**,
//!   because "unknown" and "isolated" are different answers.
//! - no path within `max_hops` is **200 with `found: false`**; a search stopped by its work cap is **200 with
//!   `truncated: true`**, because a cap that reports "no path" is a cap that lies.
//! - `topics` reports that it is **derived from item keys** — the graph has no topic field of its own, and a derived
//!   answer must say what it was derived from.

use axum::Json;
use axum::extract::{Path, Query, State};
use serde::Deserialize;

use crate::error::ApiError;
use crate::state::AppState;

/// Default neighbourhood width. Sized so a hub node does not return a wall of edges by accident.
const DEFAULT_LIMIT: usize = 50;
/// Default hops for a path query. Bounded small on purpose: this is "is A near B", not an exhaustive search.
const DEFAULT_MAX_HOPS: u8 = 3;
/// Default work cap for a path search, in visited nodes.
const DEFAULT_MAX_VISITED: usize = 20_000;

#[derive(Debug, Deserialize)]
pub struct NodeQuery {
    /// `0` returns the node alone; `1` (default) adds its one-hop neighbourhood.
    pub depth: Option<u8>,
    /// Maximum neighbours to return. Truncation is reported in the body.
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct PathQuery {
    pub from: String,
    pub to: String,
    pub max_hops: Option<u8>,
    pub max_visited: Option<usize>,
}

fn graph_enabled(state: &AppState) -> Result<(), ApiError> {
    if state.entity_graph_enabled {
        Ok(())
    } else {
        Err(ApiError::EntityGraphDisabled)
    }
}

/// `GET /v1/graph/node/:name` — the node, and (at `depth >= 1`) what touches it.
pub async fn graph_node(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Query(params): Query<NodeQuery>,
) -> Result<Json<agent_memory_core::entity_graph_nav::NodeView>, ApiError> {
    graph_enabled(&state)?;
    let depth = params.depth.unwrap_or(1).min(3);
    let limit = params.limit.unwrap_or(DEFAULT_LIMIT).min(1000);
    match state.memory.entity_graph_node(&name, depth, limit).await? {
        Some(view) => Ok(Json(view)),
        None => Err(ApiError::NotFound(format!(
            "entity `{name}` is not in the graph; try /v1/graph/topics to see what it holds, or \
             /v1/memory/workspace/graph-context?q={name} to search for it"
        ))),
    }
}

/// `GET /v1/graph/path?from=&to=` — the shortest path, its length, and whether the search was cut short.
pub async fn graph_path(
    State(state): State<AppState>,
    Query(params): Query<PathQuery>,
) -> Result<Json<agent_memory_core::entity_graph_nav::PathView>, ApiError> {
    graph_enabled(&state)?;
    let hops = params.max_hops.unwrap_or(DEFAULT_MAX_HOPS).min(8);
    let visited = params
        .max_visited
        .unwrap_or(DEFAULT_MAX_VISITED)
        .min(DEFAULT_MAX_VISITED);
    Ok(Json(
        state
            .memory
            .entity_graph_path(&params.from, &params.to, hops, visited)
            .await?,
    ))
}

/// `GET /v1/graph/topics` — what the graph holds, per topic, derived from item keys.
pub async fn graph_topics(State(state): State<AppState>) -> Result<Json<TopicsResponse>, ApiError> {
    graph_enabled(&state)?;
    let topics = state.memory.entity_graph_topics().await?;
    Ok(Json(TopicsResponse {
        derived_from: "the first path segment of each entity's item keys",
        count: topics.len(),
        topics,
    }))
}

/// OPS-022 / DEF-004: `GET /v1/graph/stats` — graph size and corpus coverage (knowledge vs telemetry).
pub async fn graph_stats(
    State(state): State<AppState>,
) -> Result<Json<agent_memory_core::entity_graph_nav::GraphStats>, ApiError> {
    graph_enabled(&state)?;
    Ok(Json(state.memory.graph_stats().await?))
}

#[derive(Debug, serde::Serialize)]
pub struct TopicsResponse {
    /// Stated in the body, not only in a doc comment: the graph has no topic field, so this list is a derivation.
    pub derived_from: &'static str,
    pub count: usize,
    pub topics: Vec<agent_memory_core::entity_graph_nav::TopicEntry>,
}
