// ---------------------------------------------------------------------------
// spec-51 (DEF-067B): legacy single-store code rows — extraction, deletion and
// generic META access for the code.redb migration. Only the migration calls
// the extraction/deletion pair; both work on raw bytes so the copy is
// byte-exact and is verified before the main rows are removed.
// ---------------------------------------------------------------------------
#[cfg(feature = "code-index")]
impl RedbStore {
    /// Read every row the legacy layout gave the code graph: `CODE_*` entities, their non-mentions
    /// relations, all `code_files` rows and the `code_digest/*` meta entries.
    pub fn code_rows_snapshot(&self) -> Result<crate::store::code_store::CodeRows> {
        use crate::entity_graph::{EntityRecord, RelationRecord};
        use crate::store::schema;
        let rtx = self.db_handle().begin_read()?;
        let mut entities: Vec<(String, Vec<u8>)> = Vec::new();
        let mut code_keys: std::collections::HashSet<String> = std::collections::HashSet::new();
        if let Ok(et) = rtx.open_table(schema::ENTITY) {
            for row in et.iter()? {
                let (k, v) = row?;
                if let Ok(e) = bincode::deserialize::<EntityRecord>(v.value())
                    && e.entity_type.starts_with("CODE_")
                {
                    let key = k.value().to_string();
                    code_keys.insert(key.clone());
                    entities.push((key, v.value().to_vec()));
                }
            }
        }
        let mut relations: Vec<(String, Vec<u8>)> = Vec::new();
        if let Ok(rt) = rtx.open_table(schema::RELATION) {
            for row in rt.iter()? {
                let (k, v) = row?;
                if let Ok(r) = bincode::deserialize::<RelationRecord>(v.value()) {
                    if crate::store::code_store::relation_is_code_owned(&r, &code_keys) {
                        relations.push((k.value().to_string(), v.value().to_vec()));
                    }
                } else {
                    // Undecodable relation row: keep it in the main store (never delete unread).
                }
            }
        }
        let mut files: Vec<(String, Vec<u8>)> = Vec::new();
        if let Ok(cf) = rtx.open_table(schema::CODE_FILES) {
            for row in cf.iter()? {
                let (k, v) = row?;
                files.push((k.value().to_string(), v.value().to_vec()));
            }
        }
        let mut digests: Vec<(String, String)> = Vec::new();
        if let Ok(meta) = rtx.open_table(schema::META) {
            for row in meta.iter()? {
                let (k, v) = row?;
                if k.value().starts_with("code_digest/") {
                    digests.push((
                        k.value().to_string(),
                        String::from_utf8_lossy(v.value()).into_owned(),
                    ));
                }
            }
        }
        Ok(crate::store::code_store::CodeRows {
            entities,
            relations,
            files,
            digests,
        })
    }

    /// Delete exactly the code rows listed in `rows` from the main store (one transaction),
    /// cleaning the entity_by_item / relation_by_entity indexes. Called ONLY after the code store
    /// has verified a byte-exact copy.
    pub fn delete_code_rows(
        &self,
        rows: &crate::store::code_store::CodeRows,
    ) -> Result<()> {
        use crate::entity_graph::{EntityRecord, RelationRecord};
        use crate::store::schema;
        let wtx = self.db_handle().begin_write()?;
        {
            let mut et = wtx.open_table(schema::ENTITY)?;
            let mut ib = wtx.open_multimap_table(schema::ENTITY_BY_ITEM)?;
            for (key, bytes) in &rows.entities {
                if let Ok(rec) = bincode::deserialize::<EntityRecord>(bytes) {
                    for item in &rec.items {
                        let _ = ib.remove(item.as_str(), key.as_str());
                    }
                }
                let _ = et.remove(key.as_str())?;
            }
        }
        {
            let mut rt = wtx.open_table(schema::RELATION)?;
            let mut re = wtx.open_multimap_table(schema::RELATION_BY_ENTITY)?;
            for (id, bytes) in &rows.relations {
                if let Ok(rec) = bincode::deserialize::<RelationRecord>(bytes) {
                    let _ = re.remove(rec.source.as_str(), id.as_str());
                    let _ = re.remove(rec.target.as_str(), id.as_str());
                }
                let _ = rt.remove(id.as_str())?;
            }
        }
        {
            let mut cf = wtx.open_table(schema::CODE_FILES)?;
            for (key, _) in &rows.files {
                let _ = cf.remove(key.as_str())?;
            }
        }
        {
            let mut meta = wtx.open_table(schema::META)?;
            for (key, _) in &rows.digests {
                let _ = meta.remove(key.as_str())?;
            }
        }
        wtx.commit()?;
        Ok(())
    }

    /// Generic META bytes (migration marker). `None` when absent.
    pub fn meta_get_bytes(&self, key: &str) -> Result<Option<Vec<u8>>> {
        use crate::store::schema;
        let rtx = self.db_handle().begin_read()?;
        let meta = rtx.open_table(schema::META)?;
        Ok(meta.get(key)?.map(|v| v.value().to_vec()))
    }

    pub fn meta_put_bytes(&self, key: &str, value: &[u8]) -> Result<()> {
        use crate::store::schema;
        let wtx = self.db_handle().begin_write()?;
        {
            let mut meta = wtx.open_table(schema::META)?;
            meta.insert(key, value)?;
        }
        wtx.commit()?;
        Ok(())
    }
}
