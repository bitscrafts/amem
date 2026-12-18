//! Offline store rebuild: copy every table of a redb file into a fresh one and prove equality
//! (spec-42, DEF-054b). redb's `compact()` grows this workload's file, so reclaiming space means
//! rebuilding into a new file; this engine never swaps files — the operator stops the service,
//! runs `amem store rebuild --src <live> --dst <new>`, and `mv`s the old file aside.
//!
//! Seams: [`StoreRefactoring`] (real [`RedbRebuilder`]) and [`IntegrityGate`] (real
//! [`PerTableDigestGate`]). The table set comes from `list_tables()` / `list_multimap_tables()`;
//! a table that is not one of the schema definitions aborts the rebuild BEFORE the destination is
//! created, so a table can never be silently left out.

use std::collections::BTreeSet;
use std::path::Path;

use redb::{
    Database, MultimapTableDefinition, MultimapTableHandle, ReadTransaction, ReadableMultimapTable,
    ReadableTable, TableDefinition, TableHandle,
};

use super::schema;
use super::table_digest::{RedbTableDigester, TableDigester};

/// Default rows per write transaction.
pub const DEFAULT_BATCH_ROWS: usize = 10_000;

/// Per-table copy summary.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct TableCopy {
    pub name: String,
    pub rows: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RebuildReport {
    pub tables: Vec<TableCopy>,
    pub total_rows: u64,
    pub src_bytes: u64,
    pub dst_bytes: u64,
    pub integrity: IntegrityReport,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegrityReport {
    pub tables_compared: usize,
    pub rows: u64,
}

/// spec-47 (DEF-058): result of an online snapshot export (consistent across tables: one read
/// transaction pins every table for the whole copy).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ExportSummary {
    pub tables: Vec<TableCopy>,
    pub total_rows: u64,
    /// Rows of `items` in the snapshot — the snapshot's own live count, independent of later writes.
    pub items_rows: u64,
    pub dst_bytes: u64,
}

pub trait IntegrityGate {
    /// Proves `dst` carries exactly the data of `src`: same tables, same row counts, same sha256
    /// over every table's ordered `k||v` stream (spec-41 digester).
    fn check(&self, src: &Path, dst: &Path) -> Result<IntegrityReport, String>;
}

pub struct PerTableDigestGate;

impl IntegrityGate for PerTableDigestGate {
    fn check(&self, src: &Path, dst: &Path) -> Result<IntegrityReport, String> {
        let dg = RedbTableDigester;
        let s = dg.digests(src).map_err(|e| format!("digest src: {e}"))?;
        let d = dg.digests(dst).map_err(|e| format!("digest dst: {e}"))?;
        let mut differing: Vec<String> = Vec::new();
        let mut names: BTreeSet<&String> = s.keys().collect();
        names.extend(d.keys());
        for n in names {
            if s.get(n) != d.get(n) {
                differing.push(format!(
                    "{n}: src={:?} dst={:?}",
                    s.get(n).map(|t| (t.rows, &t.sha256[..8])),
                    d.get(n).map(|t| (t.rows, &t.sha256[..8]))
                ));
            }
        }
        if !differing.is_empty() {
            return Err(format!(
                "integrity gate FAILED: {} table(s) differ: {}",
                differing.len(),
                differing.join("; ")
            ));
        }
        Ok(IntegrityReport {
            tables_compared: s.len(),
            rows: s.values().map(|t| t.rows).sum(),
        })
    }
}

pub trait StoreRefactoring {
    fn rebuild(
        &self,
        src: &Path,
        dst: &Path,
        gate: &dyn IntegrityGate,
    ) -> Result<RebuildReport, String>;
}

#[derive(Debug, Clone, Copy)]
pub struct RedbRebuilder {
    pub batch_rows: usize,
}

impl Default for RedbRebuilder {
    fn default() -> Self {
        Self {
            batch_rows: DEFAULT_BATCH_ROWS,
        }
    }
}

pub(crate) fn err<E: std::fmt::Display>(ctx: &str, e: E) -> String {
    format!("{ctx}: {e}")
}

/// Plain `&str -> &[u8]` table copy in key order, committing every `batch` rows.
fn copy_kv_bytes(
    rtxn: &ReadTransaction,
    dst: &Database,
    def: TableDefinition<&str, &[u8]>,
    batch: usize,
) -> Result<u64, String> {
    let name = def.name().to_string();
    let st = rtxn.open_table(def).map_err(|e| err(&name, e))?;
    let mut rows = 0u64;
    let mut pending: Vec<(String, Vec<u8>)> = Vec::with_capacity(batch);
    let flush = |pending: &mut Vec<(String, Vec<u8>)>| -> Result<(), String> {
        if pending.is_empty() {
            return Ok(());
        }
        let wt = dst.begin_write().map_err(|e| err("begin_write", e))?;
        {
            let mut t = wt.open_table(def).map_err(|e| err(&name, e))?;
            for (k, v) in pending.drain(..) {
                t.insert(k.as_str(), v.as_slice())
                    .map_err(|e| err(&name, e))?;
            }
        }
        wt.commit().map_err(|e| err("commit", e))
    };
    for row in st.iter().map_err(|e| err(&name, e))? {
        let (k, v) = row.map_err(|e| err(&name, e))?;
        pending.push((k.value().to_string(), v.value().to_vec()));
        rows += 1;
        if pending.len() >= batch.max(1) {
            flush(&mut pending)?;
        }
    }
    flush(&mut pending)?;
    Ok(rows)
}

/// Plain `&str -> ()` table (`global_keys`).
fn copy_kv_unit(
    rtxn: &ReadTransaction,
    dst: &Database,
    def: TableDefinition<&str, ()>,
    batch: usize,
) -> Result<u64, String> {
    let name = def.name().to_string();
    let st = rtxn.open_table(def).map_err(|e| err(&name, e))?;
    let mut rows = 0u64;
    let mut pending: Vec<String> = Vec::with_capacity(batch);
    let flush = |pending: &mut Vec<String>| -> Result<(), String> {
        if pending.is_empty() {
            return Ok(());
        }
        let wt = dst.begin_write().map_err(|e| err("begin_write", e))?;
        {
            let mut t = wt.open_table(def).map_err(|e| err(&name, e))?;
            for k in pending.drain(..) {
                t.insert(k.as_str(), ()).map_err(|e| err(&name, e))?;
            }
        }
        wt.commit().map_err(|e| err("commit", e))
    };
    for row in st.iter().map_err(|e| err(&name, e))? {
        let (k, _v) = row.map_err(|e| err(&name, e))?;
        pending.push(k.value().to_string());
        rows += 1;
        if pending.len() >= batch.max(1) {
            flush(&mut pending)?;
        }
    }
    flush(&mut pending)?;
    Ok(rows)
}

/// Multimap `&str -> &str` table copy; counted in values (rows).
fn copy_mm(
    rtxn: &ReadTransaction,
    dst: &Database,
    def: MultimapTableDefinition<&str, &str>,
    batch: usize,
) -> Result<u64, String> {
    let name = def.name().to_string();
    let st = rtxn.open_multimap_table(def).map_err(|e| err(&name, e))?;
    let mut rows = 0u64;
    let mut pending: Vec<(String, Vec<String>)> = Vec::new();
    let mut pending_values = 0usize;
    let flush = |pending: &mut Vec<(String, Vec<String>)>| -> Result<(), String> {
        if pending.is_empty() {
            return Ok(());
        }
        let wt = dst.begin_write().map_err(|e| err("begin_write", e))?;
        {
            let mut t = wt.open_multimap_table(def).map_err(|e| err(&name, e))?;
            for (k, vals) in pending.drain(..) {
                for v in vals {
                    t.insert(k.as_str(), v.as_str())
                        .map_err(|e| err(&name, e))?;
                }
            }
        }
        wt.commit().map_err(|e| err("commit", e))
    };
    for kv in st.iter().map_err(|e| err(&name, e))? {
        let (k, values) = kv.map_err(|e| err(&name, e))?;
        let key = k.value().to_string();
        let mut vals: Vec<String> = Vec::new();
        for v in values {
            let v = v.map_err(|e| err(&name, e))?;
            vals.push(v.value().to_string());
        }
        rows += vals.len() as u64;
        pending_values += vals.len();
        pending.push((key, vals));
        if pending_values >= batch.max(1) {
            flush(&mut pending)?;
            pending_values = 0;
        }
    }
    flush(&mut pending)?;
    Ok(rows)
}

/// The schema table names the copier knows: a name present in a file but missing here is an
/// error that names it (a table can never be silently left out of a rebuild or an export).
pub(crate) fn validate_tables(
    plain: &BTreeSet<String>,
    mm: &BTreeSet<String>,
) -> Result<(), String> {
    let known_plain: BTreeSet<&str> = [
        "items",
        "vectors",
        "pending_vectors",
        "archive",
        "archive_versions",
        "meta",
        "usage",
        "entity",
        "relation",
        "code_files",
        "global_keys",
    ]
    .into_iter()
    .collect();
    let known_mm: BTreeSet<&str> = [
        "topic_index",
        "shared_index",
        "tag_index",
        "entity_by_item",
        "relation_by_entity",
    ]
    .into_iter()
    .collect();
    let unknown: Vec<&str> = plain
        .iter()
        .filter(|n| !known_plain.contains(n.as_str()))
        .map(|s| s.as_str())
        .chain(
            mm.iter()
                .filter(|n| !known_mm.contains(n.as_str()))
                .map(|s| s.as_str()),
        )
        .collect();
    if !unknown.is_empty() {
        return Err(format!(
            "unknown table(s) in the source file, refusing to copy a partial store: {}",
            unknown.join(", ")
        ));
    }
    Ok(())
}

/// Copy one known table by name; an unknown name is an error that names it.
pub(crate) fn copy_named_table(
    rtxn: &ReadTransaction,
    dst: &Database,
    name: &str,
    batch: usize,
) -> Result<u64, String> {
    match name {
        "items" => copy_kv_bytes(rtxn, dst, schema::ITEMS, batch),
        "vectors" => copy_kv_bytes(rtxn, dst, schema::VECTORS, batch),
        "pending_vectors" => copy_kv_bytes(rtxn, dst, schema::PENDING_VECTORS, batch),
        "archive" => copy_kv_bytes(rtxn, dst, schema::ARCHIVE, batch),
        "archive_versions" => copy_kv_bytes(rtxn, dst, schema::ARCHIVE_VERSIONS, batch),
        "meta" => copy_kv_bytes(rtxn, dst, schema::META, batch),
        "usage" => copy_kv_bytes(rtxn, dst, schema::USAGE, batch),
        "entity" => copy_kv_bytes(rtxn, dst, schema::ENTITY, batch),
        "relation" => copy_kv_bytes(rtxn, dst, schema::RELATION, batch),
        "code_files" => copy_kv_bytes(rtxn, dst, schema::CODE_FILES, batch),
        "global_keys" => copy_kv_unit(rtxn, dst, schema::GLOBAL_KEYS, batch),
        "topic_index" => copy_mm(rtxn, dst, schema::TOPIC_INDEX, batch),
        "shared_index" => copy_mm(rtxn, dst, schema::SHARED_INDEX, batch),
        "tag_index" => copy_mm(rtxn, dst, schema::TAG_INDEX, batch),
        "entity_by_item" => copy_mm(rtxn, dst, schema::ENTITY_BY_ITEM, batch),
        "relation_by_entity" => copy_mm(rtxn, dst, schema::RELATION_BY_ENTITY, batch),
        other => Err(format!(
            "unknown table `{other}` in the source file — refusing to leave it out of the rebuild"
        )),
    }
}

/// The table names present in `src`, plain and multimap, from redb's own listing.
pub(crate) fn listed_tables(
    rtxn: &ReadTransaction,
) -> Result<(BTreeSet<String>, BTreeSet<String>), String> {
    let plain: BTreeSet<String> = rtxn
        .list_tables()
        .map_err(|e| err("list_tables", e))?
        .map(|h| h.name().to_string())
        .collect();
    let mm: BTreeSet<String> = rtxn
        .list_multimap_tables()
        .map_err(|e| err("list_multimap_tables", e))?
        .map(|h| h.name().to_string())
        .collect();
    Ok((plain, mm))
}

impl StoreRefactoring for RedbRebuilder {
    fn rebuild(
        &self,
        src: &Path,
        dst: &Path,
        gate: &dyn IntegrityGate,
    ) -> Result<RebuildReport, String> {
        if !src.is_file() {
            return Err(format!("source is not a file: {}", src.display()));
        }
        if src == dst {
            return Err("source and destination are the same path".to_string());
        }
        if dst.exists() {
            return Err(format!(
                "destination already exists: {} — refusing to overwrite (choose a new path)",
                dst.display()
            ));
        }
        // Opening the source takes redb's file lock: a running service makes this fail, which is
        // the intended refusal (only an offline file can be rebuilt).
        let src_db = Database::open(src).map_err(|e| {
            format!(
                "cannot open source {} (a live service holds its lock, or the file is unreadable): {e}",
                src.display()
            )
        })?;
        let rtxn = src_db.begin_read().map_err(|e| err("begin_read", e))?;
        let (plain, mm) = listed_tables(&rtxn)?;
        // Validate the table set BEFORE creating the destination.
        validate_tables(&plain, &mm)?;
        let dst_db = Database::create(dst).map_err(|e| err("create destination", e))?;
        let mut tables = Vec::new();
        let mut total_rows = 0u64;
        for name in plain.iter().chain(mm.iter()) {
            let rows = copy_named_table(&rtxn, &dst_db, name, self.batch_rows)?;
            total_rows += rows;
            tables.push(TableCopy {
                name: name.clone(),
                rows,
            });
        }
        drop(rtxn);
        drop(dst_db);
        drop(src_db);
        let integrity = gate.check(src, dst)?;
        let src_bytes = std::fs::metadata(src).map(|m| m.len()).unwrap_or(0);
        let dst_bytes = std::fs::metadata(dst).map(|m| m.len()).unwrap_or(0);
        Ok(RebuildReport {
            tables,
            total_rows,
            src_bytes,
            dst_bytes,
            integrity,
        })
    }
}
