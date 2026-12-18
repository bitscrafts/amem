//! Code-index ingestion routes (spec-33 / F4).
//!
//! The deployed service runs on a host that has no `/projects` (measured 2026-12-15), and the CLI cannot open
//! the live store while the service holds it (`Database already open`). So the extractor must run WHERE THE FILES
//! ARE and the graph must be built where the STORE IS. These two routes are that seam:
//!
//! ```text
//! GET  /v1/code/:repo/files   path -> sha256 of every file the server already has for this repo
//! POST /v1/code/:repo/facts   { updates: [{path, sha256, facts}], deleted: [path] } -> IndexReport
//! ```
//!
//! The client (`amem index <path> --base-url …`) walks the tree, hashes, parses only the changed files and sends
//! them. The server merges them into the repo's facts, re-resolves the WHOLE repo (so inbound edges survive an
//! edit) and writes only the graph delta. The service's in-memory snapshot is reloaded afterwards, so the next
//! navigation read sees the new nodes.

use axum::Json;
use axum::extract::{Path, Query, State};
use serde::{Deserialize, Serialize};

use crate::error::ApiError;
use crate::state::AppState;

fn graph_enabled(state: &AppState) -> Result<(), ApiError> {
    if state.entity_graph_enabled {
        Ok(())
    } else {
        Err(ApiError::EntityGraphDisabled)
    }
}

/// Validate a repo name: it becomes a prefix of `CODE_FILES` keys and of node names, so a name with the NUL
/// separator or a slash would forge another repo's rows.
fn check_repo(repo: &str) -> Result<(), ApiError> {
    if repo.is_empty() || repo.contains('\0') || repo.contains('/') || repo.contains(':') {
        return Err(ApiError::BadRequest(format!(
            "invalid repo name {repo:?}: must be non-empty and contain no '/', ':' or NUL"
        )));
    }
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct FilesResponse {
    pub repo: String,
    /// The extractor version the stored facts were produced by (DEF-022): a client whose own version differs
    /// must reparse EVERY file, because the parser changed while the bytes did not.
    pub extractor_version: u32,
    /// repo-relative path -> sha256 of the bytes the server has facts for
    pub files: std::collections::BTreeMap<String, String>,
}

/// `GET /v1/code/:repo/files`
pub async fn code_files(
    State(state): State<AppState>,
    Path(repo): Path<String>,
) -> Result<Json<FilesResponse>, ApiError> {
    graph_enabled(&state)?;
    check_repo(&repo)?;
    let (files, extractor_version) = state.memory.code_files_index(&repo).await?;
    Ok(Json(FilesResponse {
        repo,
        extractor_version,
        files,
    }))
}

#[derive(Debug, Deserialize)]
pub struct FactsRequest {
    #[serde(default)]
    pub updates: Vec<agent_memory_core::code_index::FileFactsUpdate>,
    #[serde(default)]
    pub deleted: Vec<String>,
    /// O5: the client's tree digest (sorted path/sha/extractor); a matching digest with an empty
    /// update set lets the server return before scanning or decoding.
    #[serde(default)]
    pub digest: Option<String>,
}

/// `POST /v1/code/:repo/facts`
pub async fn code_apply(
    State(state): State<AppState>,
    Path(repo): Path<String>,
    Json(req): Json<FactsRequest>,
) -> Result<Json<agent_memory_core::code_index::IndexReport>, ApiError> {
    graph_enabled(&state)?;
    check_repo(&repo)?;
    for up in &req.updates {
        if up.path.contains('\0') || up.path.starts_with('/') {
            return Err(ApiError::BadRequest(format!(
                "invalid path {:?}: must be repo-relative with no NUL",
                up.path
            )));
        }
    }
    let report = state
        .memory
        .code_index_apply(&repo, req.updates, req.deleted, req.digest.as_deref())
        .await?;
    Ok(Json(report))
}

#[derive(Debug, Serialize)]
pub struct PurgeResponse {
    pub repo: String,
    pub rows_removed: usize,
}

/// `DELETE /v1/code/:repo` — remove every code row this repo owns (entities, their relations, the
/// `CODE_FILES` states). The repair path for a store whose state was unreadable: a lost `CodeFileState`
/// puts the rows it owned out of reach of the delta write, so they can only be removed by prefix.
pub async fn code_purge(
    State(state): State<AppState>,
    Path(repo): Path<String>,
) -> Result<Json<PurgeResponse>, ApiError> {
    graph_enabled(&state)?;
    check_repo(&repo)?;
    let rows_removed = state.memory.code_purge(&repo).await?;
    Ok(Json(PurgeResponse { repo, rows_removed }))
}

/// Query for `GET /v1/code/:repo/impact`: the repo-relative file an edit touched, plus optional
/// closure bounds.
#[derive(Debug, Deserialize)]
pub struct ImpactQuery {
    pub file: String,
    #[serde(default)]
    pub depth: Option<u8>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct ImpactResponse {
    pub repo: String,
    pub file: String,
    /// `None` when the file has no indexed symbols (unknown file != no impact).
    pub report: Option<agent_memory_core::code_impact::ImpactReport>,
}

/// `GET /v1/code/:repo/impact?file=<path>&depth=&limit=` — callers of every code symbol in a
/// file (NEED-021: the post-edit impact note; also usable by any agent after editing a file).
pub async fn code_impact(
    State(state): State<AppState>,
    Path(repo): Path<String>,
    Query(params): Query<ImpactQuery>,
) -> Result<Json<ImpactResponse>, ApiError> {
    graph_enabled(&state)?;
    check_repo(&repo)?;
    let depth = params.depth.unwrap_or(2).clamp(1, 5);
    let limit = params.limit.unwrap_or(50).clamp(1, 200);
    let report = state
        .memory
        .code_file_callers(&repo, &params.file, depth, limit)
        .await?;
    Ok(Json(ImpactResponse {
        repo,
        file: params.file,
        report,
    }))
}
