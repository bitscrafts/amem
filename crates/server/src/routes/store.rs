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

/// `POST /v1/store/export {"dst": "<abs path>", "batch_rows": N}` — spec-47 (DEF-058): write a
/// consistent snapshot of the live store to a NEW file under the configured export root
/// (`AMEM_EXPORT_DIR`). Refuses when the root is unset, the destination is outside it, not
/// absolute, or already exists. The service keeps serving; the snapshot is one read transaction.
#[derive(serde::Deserialize)]
pub struct ExportRequest {
    pub dst: String,
    #[serde(default)]
    pub batch_rows: Option<usize>,
    /// spec-51: `main` (default) or `code` (`code.redb`).
    #[serde(default)]
    pub store: Option<String>,
}

/// Pure path policy shared by the handler and its tests.
pub fn export_dst_allowed(root: &std::path::Path, dst: &std::path::Path) -> Result<(), String> {
    if !dst.is_absolute() {
        return Err("dst must be an absolute path".to_string());
    }
    let parent = dst
        .parent()
        .ok_or_else(|| "dst has no parent directory".to_string())?;
    let root_c = std::fs::canonicalize(root)
        .map_err(|e| format!("export root {} unusable: {e}", root.display()))?;
    let parent_c = std::fs::canonicalize(parent)
        .map_err(|e| format!("dst parent {} unusable: {e}", parent.display()))?;
    if !parent_c.starts_with(&root_c) {
        return Err(format!(
            "dst {} is outside the export root {}",
            dst.display(),
            root.display()
        ));
    }
    if dst.exists() {
        return Err(format!(
            "dst {} already exists — refusing to overwrite",
            dst.display()
        ));
    }
    Ok(())
}

pub async fn store_export(
    State(state): State<AppState>,
    Json(req): Json<ExportRequest>,
) -> Response {
    let root = match std::env::var_os("AMEM_EXPORT_DIR").filter(|v| !v.is_empty()) {
        Some(v) => std::path::PathBuf::from(v),
        None => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                "export disabled: AMEM_EXPORT_DIR is not set on the service".to_string(),
            )
                .into_response();
        }
    };
    let dst = std::path::PathBuf::from(&req.dst);
    if let Err(reason) = export_dst_allowed(&root, &dst) {
        return (StatusCode::BAD_REQUEST, reason).into_response();
    }
    let batch = req
        .batch_rows
        .unwrap_or(agent_memory_core::store::rebuild::DEFAULT_BATCH_ROWS);
    let exported = match req.store.as_deref().unwrap_or("main") {
        "main" => state.memory.export_snapshot(&dst, batch).await,
        "code" => state.memory.export_code_snapshot(&dst, batch).await,
        other => {
            return (
                StatusCode::BAD_REQUEST,
                format!("unknown store {other:?}: use `main` or `code`"),
            )
                .into_response();
        }
    };
    match exported {
        Ok(summary) => Json(summary).into_response(),
        Err(reason) => (StatusCode::SERVICE_UNAVAILABLE, reason).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_destination_must_be_absolute_inside_the_root_and_new() {
        let root = tempfile::tempdir().unwrap();
        let sub = root.path().join("gen");
        std::fs::create_dir_all(&sub).unwrap();
        let dst = sub.join("agent-memory.redb");
        assert!(export_dst_allowed(root.path(), &dst).is_ok());
        // relative path refused
        assert!(export_dst_allowed(root.path(), std::path::Path::new("rel.redb")).is_err());
        // outside the root refused
        let other = tempfile::tempdir().unwrap();
        let outside = other.path().join("x.redb");
        let err = export_dst_allowed(root.path(), &outside).unwrap_err();
        assert!(err.contains("outside the export root"), "{err}");
        // existing destination refused
        std::fs::write(&dst, b"x").unwrap();
        let err = export_dst_allowed(root.path(), &dst).unwrap_err();
        assert!(err.contains("already exists"), "{err}");
        // near-miss: a sibling dir whose name only starts with the root name is outside
        let sibling = root.path().with_file_name(format!(
            "{}-evil",
            root.path().file_name().unwrap().to_string_lossy()
        ));
        std::fs::create_dir_all(sibling.join("g")).unwrap();
        let evil = sibling.join("g/x.redb");
        assert!(export_dst_allowed(root.path(), &evil).is_err());
        let _ = std::fs::remove_dir_all(&sibling);
    }
}
