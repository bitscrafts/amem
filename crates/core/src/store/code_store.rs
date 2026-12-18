//! spec-51 (DEF-067B): `code.redb` — the code graph in its own redb database, opened alongside
//! the main memory store (`agent-memory.redb`). Holds the code rows only: `entity`/`relation`
//! pairs for CODE_FILE/CODE_SYMBOL nodes, their `entity_by_item`/`relation_by_entity` indexes,
//! the `code_files` ownership rows and the per-repo `code_digest/*` meta keys. `mentions` edges
//! (corpus entity -> code symbol) stay in the MAIN store — they are the bridge the memory graph
//! lane reads.

#![cfg(feature = "code-index")]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use redb::{Database, ReadableMultimapTable, ReadableTable};

use crate::entity_graph::{EntityRecord, RELATION_KIND_MENTIONS, RelationRecord};
use crate::error::Result;
use crate::store::code_graph::CodeGraphStore;
use crate::store::schema;

pub struct CodeRedbStore {
    db: Arc<Database>,
    path: PathBuf,
}

/// Rows owned by the legacy single-store code graph, read out of the main store for migration.
pub struct CodeRows {
    pub entities: Vec<(String, Vec<u8>)>,
    pub relations: Vec<(String, Vec<u8>)>,
    pub files: Vec<(String, Vec<u8>)>,
    pub digests: Vec<(String, String)>,
}

impl CodeRows {
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
            && self.relations.is_empty()
            && self.files.is_empty()
            && self.digests.is_empty()
    }
}

impl CodeRedbStore {
    /// Open (or create) `<data_dir>/code.redb` and materialise its six tables.
    pub fn open(data_dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(data_dir).map_err(|source| crate::error::Error::Io {
            path: data_dir.to_path_buf(),
            source,
        })?;
        let path = data_dir.join("code.redb");
        let db = Arc::new(Database::create(&path)?);
        let wtx = db.begin_write()?;
        {
            let _e = wtx.open_table(schema::ENTITY)?;
            let _r = wtx.open_table(schema::RELATION)?;
            let _eb = wtx.open_multimap_table(schema::ENTITY_BY_ITEM)?;
            let _re = wtx.open_multimap_table(schema::RELATION_BY_ENTITY)?;
            let _cf = wtx.open_table(schema::CODE_FILES)?;
            let _m = wtx.open_table(schema::META)?;
        }
        wtx.commit()?;
        Ok(Self { db, path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn counts(&self) -> Result<(usize, usize, usize)> {
        let rtx = self.db.begin_read()?;
        let et = rtx.open_table(schema::ENTITY)?;
        let rt = rtx.open_table(schema::RELATION)?;
        let cf = rtx.open_table(schema::CODE_FILES)?;
        Ok((et.iter()?.count(), rt.iter()?.count(), cf.iter()?.count()))
    }

    pub fn has_rows(&self) -> Result<bool> {
        let (e, r, f) = self.counts()?;
        if e + r + f > 0 {
            return Ok(true);
        }
        let rtx = self.db.begin_read()?;
        let meta = rtx.open_table(schema::META)?;
        for row in meta.iter()? {
            let (k, _) = row?;
            if k.value().starts_with("code_digest/") {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Raw dump of every code graph row (for the merged in-memory snapshot).
    pub fn dump_graph(&self) -> Result<(Vec<EntityRecord>, Vec<RelationRecord>)> {
        let rtx = self.db.begin_read()?;
        let mut entities = Vec::new();
        for row in rtx.open_table(schema::ENTITY)?.iter()? {
            let (_, v) = row?;
            entities.push(bincode::deserialize::<EntityRecord>(v.value())?);
        }
        let mut relations = Vec::new();
        for row in rtx.open_table(schema::RELATION)?.iter()? {
            let (_, v) = row?;
            relations.push(deserialize_relation(v.value())?);
        }
        Ok((entities, relations))
    }

    /// Write a legacy main-store code graph into this store in ONE transaction (migration).
    /// Idempotent: inserts overwrite by key, so a rerun after a crash copies the same rows again.
    pub fn import_rows(&self, rows: &CodeRows) -> Result<()> {
        let wtx = self.db.begin_write()?;
        {
            let mut et = wtx.open_table(schema::ENTITY)?;
            let mut ib = wtx.open_multimap_table(schema::ENTITY_BY_ITEM)?;
            for (key, bytes) in &rows.entities {
                et.insert(key.as_str(), bytes.as_slice())?;
                let e: EntityRecord = bincode::deserialize(bytes)?;
                for item in &e.items {
                    ib.insert(item.as_str(), key.as_str())?;
                }
            }
        }
        {
            let mut rt = wtx.open_table(schema::RELATION)?;
            let mut re = wtx.open_multimap_table(schema::RELATION_BY_ENTITY)?;
            for (id, bytes) in &rows.relations {
                rt.insert(id.as_str(), bytes.as_slice())?;
                let r: RelationRecord = bincode::deserialize(bytes)?;
                re.insert(r.source.as_str(), id.as_str())?;
                re.insert(r.target.as_str(), id.as_str())?;
            }
        }
        {
            let mut cf = wtx.open_table(schema::CODE_FILES)?;
            for (key, bytes) in &rows.files {
                cf.insert(key.as_str(), bytes.as_slice())?;
            }
        }
        {
            let mut meta = wtx.open_table(schema::META)?;
            for (key, digest) in &rows.digests {
                meta.insert(key.as_str(), digest.as_bytes())?;
            }
        }
        wtx.commit()?;
        Ok(())
    }

    /// Byte-exact read-back: every row of `rows` must be present here with the same bytes
    /// (and the same counts). The migration deletes from the main store ONLY after this passes.
    pub fn verify_rows(
        &self,
        rows: &CodeRows,
    ) -> crate::error::Result<std::result::Result<(), String>> {
        let rtx = self.db.begin_read()?;
        let et = rtx.open_table(schema::ENTITY)?;
        let rt = rtx.open_table(schema::RELATION)?;
        let cf = rtx.open_table(schema::CODE_FILES)?;
        let meta = rtx.open_table(schema::META)?;
        let (ne, nr, nf) = (et.iter()?.count(), rt.iter()?.count(), cf.iter()?.count());
        if ne != rows.entities.len() {
            return Ok(Err(format!(
                "entity rows {ne} != copied {}",
                rows.entities.len()
            )));
        }
        if nr != rows.relations.len() {
            return Ok(Err(format!(
                "relation rows {nr} != copied {}",
                rows.relations.len()
            )));
        }
        if nf != rows.files.len() {
            return Ok(Err(format!(
                "code_files rows {nf} != copied {}",
                rows.files.len()
            )));
        }
        for (key, bytes) in &rows.entities {
            match et.get(key.as_str())? {
                Some(v) if v.value() == bytes.as_slice() => {}
                _ => return Ok(Err(format!("entity {key} differs after copy"))),
            }
        }
        for (id, bytes) in &rows.relations {
            match rt.get(id.as_str())? {
                Some(v) if v.value() == bytes.as_slice() => {}
                _ => return Ok(Err(format!("relation {id} differs after copy"))),
            }
        }
        for (key, bytes) in &rows.files {
            match cf.get(key.as_str())? {
                Some(v) if v.value() == bytes.as_slice() => {}
                _ => return Ok(Err(format!("code_files {key} differs after copy"))),
            }
        }
        for (key, digest) in &rows.digests {
            match meta.get(key.as_str())? {
                Some(v) if v.value() == digest.as_bytes() => {}
                _ => return Ok(Err(format!("meta {key} differs after copy"))),
            }
        }
        Ok(Ok(()))
    }

    /// spec-47 machinery reused: every table of `code.redb` copied under one read transaction
    /// into a fresh file (all its tables are a known subset of the schema table set).
    pub fn export_snapshot(
        &self,
        dst: &Path,
        batch_rows: usize,
    ) -> std::result::Result<crate::store::rebuild::ExportSummary, String> {
        crate::store::rebuild_export::export_snapshot(&self.db, dst, batch_rows)
    }
}

fn deserialize_relation(bytes: &[u8]) -> Result<RelationRecord> {
    if let Ok(r) = bincode::deserialize::<RelationRecord>(bytes) {
        return Ok(r);
    }
    #[derive(serde::Deserialize)]
    struct LegacyRelation {
        source: String,
        target: String,
        description: String,
        strength: f64,
        items: Vec<String>,
    }
    let l: LegacyRelation = bincode::deserialize(bytes)?;
    Ok(RelationRecord {
        source: l.source,
        target: l.target,
        description: l.description,
        kind: crate::entity_graph::RELATION_KIND_RELATED.to_string(),
        strength: l.strength,
        items: l.items,
    })
}

impl CodeGraphStore for CodeRedbStore {
    fn code_files_for_repo(
        &self,
        repo: &str,
    ) -> Result<BTreeMap<String, crate::code_index::CodeFileState>> {
        let rtx = self.db.begin_read()?;
        let mut out = BTreeMap::new();
        let prefix = format!("{repo}\0");
        for row in rtx.open_table(schema::CODE_FILES)?.iter()? {
            let (k, v) = row?;
            let Some(rel) = k.value().strip_prefix(&prefix) else {
                continue;
            };
            out.insert(
                rel.to_string(),
                crate::code_index::decode_code_file_state(v.value())?,
            );
        }
        Ok(out)
    }

    fn code_repo_digest(&self, repo: &str) -> Result<Option<String>> {
        let rtx = self.db.begin_read()?;
        let meta = rtx.open_table(schema::META)?;
        Ok(meta
            .get(format!("code_digest/{repo}").as_str())?
            .map(|v| String::from_utf8_lossy(v.value()).into_owned()))
    }

    fn set_code_repo_digest(&self, repo: &str, digest: &str) -> Result<()> {
        let wtx = self.db.begin_write()?;
        {
            let mut meta = wtx.open_table(schema::META)?;
            meta.insert(format!("code_digest/{repo}").as_str(), digest.as_bytes())?;
        }
        wtx.commit()?;
        Ok(())
    }

    fn apply_code_graph_delta(
        &self,
        repo: &str,
        delete_entities: &[String],
        delete_relations: &[String],
        _delete_items: &[String],
        delete_files: &[String],
        entities: &[EntityRecord],
        relations: &[RelationRecord],
        states: &BTreeMap<String, crate::code_index::CodeFileState>,
    ) -> Result<()> {
        let wtx = self.db.begin_write()?;
        {
            let mut et = wtx.open_table(schema::ENTITY)?;
            let mut ib = wtx.open_multimap_table(schema::ENTITY_BY_ITEM)?;
            for key in delete_entities {
                if let Some(old) = et.remove(key.as_str())?
                    && let Ok(rec) = bincode::deserialize::<EntityRecord>(old.value())
                {
                    for item in &rec.items {
                        let _ = ib.remove(item.as_str(), key.as_str());
                    }
                }
            }
            for e in entities {
                let key = crate::entity_graph::graph_key(&e.name);
                et.insert(key.as_str(), bincode::serialize(e)?.as_slice())?;
                for item in &e.items {
                    ib.insert(item.as_str(), key.as_str())?;
                }
            }
        }
        {
            let mut rt = wtx.open_table(schema::RELATION)?;
            let mut re = wtx.open_multimap_table(schema::RELATION_BY_ENTITY)?;
            for id in delete_relations {
                if let Some(old) = rt.remove(id.as_str())?
                    && let Ok(rec) = bincode::deserialize::<RelationRecord>(old.value())
                {
                    let _ = re.remove(rec.source.as_str(), id.as_str());
                    let _ = re.remove(rec.target.as_str(), id.as_str());
                }
            }
            for r in relations {
                let id = RelationRecord::edge_id(&r.source, &r.target, &r.description, &r.kind);
                rt.insert(id.as_str(), bincode::serialize(r)?.as_slice())?;
                re.insert(r.source.as_str(), id.as_str())?;
                re.insert(r.target.as_str(), id.as_str())?;
            }
        }
        {
            let mut cf = wtx.open_table(schema::CODE_FILES)?;
            for path in delete_files {
                let key = format!("{repo}\0{path}");
                let _ = cf.remove(key.as_str())?;
            }
            for (path, st) in states {
                let key = format!("{repo}\0{path}");
                cf.insert(
                    key.as_str(),
                    crate::code_index::encode_code_file_state(st)?.as_slice(),
                )?;
            }
        }
        wtx.commit()?;
        Ok(())
    }

    fn purge_code_repo(&self, repo: &str) -> Result<usize> {
        let wtx = self.db.begin_write()?;
        let mut removed = 0usize;
        let prefix = format!("{repo}:");
        let file_prefix = format!("{repo}\0");
        {
            let mut et = wtx.open_table(schema::ENTITY)?;
            let mut rt = wtx.open_table(schema::RELATION)?;
            let mut re = wtx.open_multimap_table(schema::RELATION_BY_ENTITY)?;
            let mut eti = wtx.open_multimap_table(schema::ENTITY_BY_ITEM)?;
            let mut cf = wtx.open_table(schema::CODE_FILES)?;
            let mut keys: Vec<String> = Vec::new();
            for row in et.iter()? {
                let (k, v) = row?;
                let Ok(e) = bincode::deserialize::<EntityRecord>(v.value()) else {
                    if k.value().starts_with(&prefix) {
                        keys.push(k.value().to_string());
                    }
                    continue;
                };
                if e.entity_type.starts_with("CODE_") && e.name.starts_with(&prefix) {
                    keys.push(k.value().to_string());
                }
            }
            let mut rel_ids: Vec<String> = Vec::new();
            for key in &keys {
                for id in re.get(key.as_str())? {
                    rel_ids.push(id?.value().to_string());
                }
            }
            rel_ids.sort();
            rel_ids.dedup();
            for id in &rel_ids {
                if let Some(v) = rt.remove(id.as_str())?
                    && let Ok(rec) = bincode::deserialize::<RelationRecord>(v.value())
                {
                    let _ = re.remove(rec.source.as_str(), id.as_str());
                    let _ = re.remove(rec.target.as_str(), id.as_str());
                    removed += 1;
                }
            }
            for key in &keys {
                if let Some(v) = et.remove(key.as_str())?
                    && let Ok(e) = bincode::deserialize::<EntityRecord>(v.value())
                {
                    for item in &e.items {
                        let _ = eti.remove(item.as_str(), key.as_str());
                    }
                    removed += 1;
                }
            }
            let mut dead: Vec<String> = Vec::new();
            for row in cf.iter()? {
                let (k, _) = row?;
                if k.value().starts_with(&file_prefix) {
                    dead.push(k.value().to_string());
                }
            }
            for k in dead {
                if cf.remove(k.as_str())?.is_some() {
                    removed += 1;
                }
            }
        }
        wtx.commit()?;
        Ok(removed)
    }
}

/// True for a relation that belongs to the code graph (never the `mentions` bridge, which lives
/// in the main store). Used by the migration to decide ownership.
pub fn relation_is_code_owned(
    record: &RelationRecord,
    code_keys: &std::collections::HashSet<String>,
) -> bool {
    record.kind != RELATION_KIND_MENTIONS
        && (code_keys.contains(&record.source) || code_keys.contains(&record.target))
}
