//! `amem store rebuild` — offline rebuild of a store file into a fresh one (spec-42, DEF-054b).
//!
//! The service must be stopped: redb's own file lock refuses an open file. The command never
//! swaps files — the operator `mv`s the old store aside and the new one into place.

use std::path::Path;

use agent_memory_core::store::rebuild::{
    DEFAULT_BATCH_ROWS, PerTableDigestGate, RedbRebuilder, StoreRefactoring,
};

pub fn run_rebuild(src: &Path, dst: &Path, batch_rows: Option<usize>, json: bool) -> i32 {
    if !src.is_absolute() || !dst.is_absolute() {
        eprintln!(
            "REFUSE: --src and --dst must be ABSOLUTE paths (a relative path opens the wrong file)"
        );
        return 2;
    }
    let rebuilder = RedbRebuilder {
        batch_rows: batch_rows.unwrap_or(DEFAULT_BATCH_ROWS),
    };
    match rebuilder.rebuild(src, dst, &PerTableDigestGate) {
        Ok(report) => {
            if json {
                let tables: Vec<serde_json::Value> = report
                    .tables
                    .iter()
                    .map(|t| serde_json::json!({"name": t.name, "rows": t.rows}))
                    .collect();
                let obj = serde_json::json!({
                    "src": src.display().to_string(),
                    "dst": dst.display().to_string(),
                    "tables": tables,
                    "total_rows": report.total_rows,
                    "src_bytes": report.src_bytes,
                    "dst_bytes": report.dst_bytes,
                    "integrity_tables": report.integrity.tables_compared,
                    "integrity_rows": report.integrity.rows,
                });
                println!("{obj}");
            } else {
                for t in &report.tables {
                    println!("table\t{}\t{}", t.name, t.rows);
                }
                println!(
                    "tables={} tables_rows={} src_bytes={} dst_bytes={} integrity_tables={} integrity_rows={}",
                    report.tables.len(),
                    report.total_rows,
                    report.src_bytes,
                    report.dst_bytes,
                    report.integrity.tables_compared,
                    report.integrity.rows,
                );
            }
            0
        }
        Err(e) => {
            eprintln!("REFUSE: {e}");
            2
        }
    }
}
