//! spec-51 (DEF-067B): the one-time split of code rows out of the legacy single store.
//!
//! `code_rows_snapshot` reads the code-owned rows from the main store; they are written into
//! `code.redb`, verified byte-exact there, and ONLY THEN deleted from the main store. A crash after
//! the copy but before the delete leaves both copies; the next boot copies the same rows again
//! (idempotent by key) and finishes the delete — nothing is ever deleted unverified.

#![cfg(feature = "code-index")]

use crate::error::Result;
use crate::store::RedbStore;
use crate::store::code_store::CodeRedbStore;

pub const MIGRATION_MARKER: &str = "migration/code_split_v1";

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MigrationReport {
    pub already_done: bool,
    pub entities: usize,
    pub relations: usize,
    pub files: usize,
    pub digests: usize,
}

pub fn migrate_code_rows(main: &RedbStore, code: &CodeRedbStore) -> Result<MigrationReport> {
    if main.meta_get_bytes(MIGRATION_MARKER)?.is_some() {
        return Ok(MigrationReport {
            already_done: true,
            ..Default::default()
        });
    }
    let rows = main.code_rows_snapshot()?;
    if rows.is_empty() {
        let marker = format!("empty {}", chrono::Utc::now().to_rfc3339());
        main.meta_put_bytes(MIGRATION_MARKER, marker.as_bytes())?;
        return Ok(MigrationReport {
            already_done: false,
            ..Default::default()
        });
    }
    code.import_rows(&rows)?;
    if let Err(reason) = code.verify_rows(&rows)? {
        return Err(crate::error::Error::InvalidConfig(format!(
            "code.redb copy verification failed, main store left untouched: {reason}"
        )));
    }
    main.delete_code_rows(&rows)?;
    let marker = format!(
        "entities={} relations={} files={} at={}",
        rows.entities.len(),
        rows.relations.len(),
        rows.files.len(),
        chrono::Utc::now().to_rfc3339()
    );
    main.meta_put_bytes(MIGRATION_MARKER, marker.as_bytes())?;
    Ok(MigrationReport {
        already_done: false,
        entities: rows.entities.len(),
        relations: rows.relations.len(),
        files: rows.files.len(),
        digests: rows.digests.len(),
    })
}
