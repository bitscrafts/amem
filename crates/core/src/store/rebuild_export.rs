//! spec-47 (DEF-058): online snapshot export — copy the live database into a fresh file under
//! ONE read transaction, so every table comes from the same point in time even while writers are
//! active. The offline rebuild (`rebuild.rs`) shares the same table copiers.

use std::path::Path;

use redb::Database;

use super::rebuild::{
    DEFAULT_BATCH_ROWS, ExportSummary, TableCopy, copy_named_table, err, listed_tables,
    validate_tables,
};

/// Copy the database `db` into a fresh file `dst` under ONE read transaction (point-in-time
/// consistent across every table). Never opens or locks `dst` for anyone else; refuses an existing
/// `dst`. Used by `RedbStore::export_snapshot` for the online backup.
pub fn export_snapshot(
    db: &Database,
    dst: &Path,
    batch_rows: usize,
) -> Result<ExportSummary, String> {
    if dst.exists() {
        return Err(format!(
            "destination already exists: {} — refusing to overwrite",
            dst.display()
        ));
    }
    let rtxn = db.begin_read().map_err(|e| err("begin_read", e))?;
    let (plain, mm) = listed_tables(&rtxn)?;
    validate_tables(&plain, &mm)?;
    let dst_db = Database::create(dst).map_err(|e| err("create destination", e))?;
    let mut tables = Vec::new();
    let mut total_rows = 0u64;
    let mut items_rows = 0u64;
    let batch = if batch_rows == 0 {
        DEFAULT_BATCH_ROWS
    } else {
        batch_rows
    };
    for name in plain.iter().chain(mm.iter()) {
        let rows = copy_named_table(&rtxn, &dst_db, name, batch)?;
        if name == "items" {
            items_rows = rows;
        }
        total_rows += rows;
        tables.push(TableCopy {
            name: name.clone(),
            rows,
        });
    }
    drop(rtxn);
    drop(dst_db);
    let dst_bytes = std::fs::metadata(dst).map(|m| m.len()).unwrap_or(0);
    Ok(ExportSummary {
        tables,
        total_rows,
        items_rows,
        dst_bytes,
    })
}
