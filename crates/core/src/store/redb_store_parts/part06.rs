// ---------------------------------------------------------------------------
// The entity graph (spec-12). These live here rather than in
// `entity_graph_io.rs` because `RedbStore`'s database handle is private:
// reaching it from another module would mean widening that field's visibility
// for no benefit outside this feature. The types and the cache reader stay in
// `entity_graph_io`; only the store-facing half is here.
//
// Everything below is behind the `entity-graph` feature, so the default build
// compiles none of it and existing behaviour is unchanged.
// ---------------------------------------------------------------------------
#[cfg(feature = "entity-graph")]
impl RedbStore {
    /// Materialise the entity graph, REPLACING whatever was there.
    ///
    /// Idempotent by construction: every graph table is cleared inside the same
    /// write transaction that refills it, so re-running as extraction
    /// progresses cannot double-count, and an interrupted write cannot leave a
    /// half-graph. Returns the counts read back in that same transaction.
    pub fn replace_entity_graph(
        &self,
        entities: &[crate::entity_graph::EntityRecord],
        relations: &[crate::entity_graph::RelationRecord],
    ) -> Result<crate::entity_graph_io::GraphCounts> {
        match self.replace_entity_graph_once(entities, relations) {
            Ok(v) => Ok(v),
            Err(error) => {
                self.heal(error)?;
                self.replace_entity_graph_once(entities, relations)
            }
        }
    }

    fn replace_entity_graph_once(
        &self,
        entities: &[crate::entity_graph::EntityRecord],
        relations: &[crate::entity_graph::RelationRecord],
    ) -> Result<crate::entity_graph_io::GraphCounts> {
        use crate::entity_graph::{
            EntityRecord, RELATION_KIND_CALLS, RELATION_KIND_CASE_OF, RELATION_KIND_CONTAINS,
            RELATION_KIND_IMPORTS, RelationRecord,
        };
        use crate::store::schema;

        // A corpus load REPLACES the corpus graph only (DEF-024, 2026-12-16): the code rows
        // (`CODE_*` entities and the relations the code index wrote) are a different graph that
        // shares the tables, and wiping them here deleted the code graph and the `mentions`
        // bridge on every `amem entity-graph load`. The code relations are those with a code
        // kind; `mentions` is rebuilt at the end of this transaction so it never points at an
        // entity this load removed.
        let keep_kind = |kind: &str| {
            matches!(
                kind,
                RELATION_KIND_CALLS
                    | RELATION_KIND_CASE_OF
                    | RELATION_KIND_CONTAINS
                    | RELATION_KIND_IMPORTS
            )
        };
        let wtx = self.db_handle().begin_write()?;
        let mut counts = crate::entity_graph_io::GraphCounts::default();
        {
            let mut et = wtx.open_table(schema::ENTITY)?;
            let mut ib = wtx.open_multimap_table(schema::ENTITY_BY_ITEM)?;
            let mut rt = wtx.open_table(schema::RELATION)?;
            let mut re = wtx.open_multimap_table(schema::RELATION_BY_ENTITY)?;

            // 1. Remove the corpus entities, and their ENTITY_BY_ITEM rows with them. A code entity
            //    (`CODE_*`) stays.
            let mut doomed_entities: Vec<(String, Vec<String>)> = Vec::new();
            for row in et.iter()? {
                let (k, v) = row?;
                let keep = match bincode::deserialize::<EntityRecord>(v.value()) {
                    Ok(e) => e.entity_type.starts_with("CODE_"),
                    Err(_) => false,
                };
                if !keep {
                    let items = match bincode::deserialize::<EntityRecord>(v.value()) {
                        Ok(e) => e.items,
                        Err(_) => Vec::new(),
                    };
                    doomed_entities.push((k.value().to_string(), items));
                }
            }
            for (key, items) in &doomed_entities {
                let _ = et.remove(key.as_str());
                for item in items {
                    let _ = ib.remove(item.as_str(), key.as_str());
                }
            }

            // 2. Remove the non-code relations (and their RELATION_BY_ENTITY rows). `related` is the
            //    corpus relation; `mentions` is dropped here and rebuilt below.
            let mut doomed_relations: Vec<(String, String, String)> = Vec::new();
            for row in rt.iter()? {
                let (k, v) = row?;
                let keep = match bincode::deserialize::<RelationRecord>(v.value()) {
                    Ok(r) => keep_kind(&r.kind),
                    Err(_) => false,
                };
                if !keep {
                    let (src, tgt) = match bincode::deserialize::<RelationRecord>(v.value()) {
                        Ok(r) => (r.source, r.target),
                        Err(_) => (String::new(), String::new()),
                    };
                    doomed_relations.push((k.value().to_string(), src, tgt));
                }
            }
            for (id, src, tgt) in &doomed_relations {
                let _ = rt.remove(id.as_str());
                if !src.is_empty() {
                    let _ = re.remove(src.as_str(), id.as_str());
                }
                if !tgt.is_empty() {
                    let _ = re.remove(tgt.as_str(), id.as_str());
                }
            }

            // 3. Insert the corpus graph.
            for e in entities {
                let key = crate::entity_graph::graph_key(&e.name);
                et.insert(key.as_str(), bincode::serialize(e)?.as_slice())?;
                counts.entities += 1;
                for item in &e.items {
                    ib.insert(item.as_str(), key.as_str())?;
                }
            }
            for r in relations {
                let id = RelationRecord::edge_id(&r.source, &r.target, &r.description, &r.kind);
                rt.insert(id.as_str(), bincode::serialize(r)?.as_slice())?;
                re.insert(r.source.as_str(), id.as_str())?;
                re.insert(r.target.as_str(), id.as_str())?;
                counts.relations += 1;
            }

            // 4. Rebuild the `mentions` bridge against the CODE_SYMBOL entities that are still here.
            //    Only when the code-index feature compiled `code_index` in (the bridge is made of code
            //    relations; a build without the feature has no CODE_SYMBOL entities to point at).
            #[cfg(feature = "code-index")]
            {
                // 4. Rebuild the `mentions` bridge against the CODE_SYMBOL entities that are still here.
                let mut code_symbols: Vec<EntityRecord> = Vec::new();
                for row in et.iter()? {
                    let (_, v) = row?;
                    if let Ok(e) = bincode::deserialize::<EntityRecord>(v.value())
                        && e.entity_type == "CODE_SYMBOL"
                    {
                        code_symbols.push(e);
                    }
                }
                let bridge = crate::code_index::mentions_for(entities, &code_symbols);
                for r in &bridge {
                    let id = RelationRecord::edge_id(&r.source, &r.target, &r.description, &r.kind);
                    rt.insert(id.as_str(), bincode::serialize(r)?.as_slice())?;
                    re.insert(r.source.as_str(), id.as_str())?;
                    re.insert(r.target.as_str(), id.as_str())?;
                }
            }
        }
        wtx.commit()?;
        Ok(counts)
    }

    /// Read the whole entity graph out of the tables.
    ///
    /// Used by the reader, which works as a pure function over records so its
    /// ranking and determinism are testable without a store. For this corpus
    /// size a full read is far cheaper than a per-query index would be, and it
    /// keeps the reader free of I/O.
    pub fn dump_entity_graph(
        &self,
    ) -> Result<(
        Vec<crate::entity_graph::EntityRecord>,
        Vec<crate::entity_graph::RelationRecord>,
    )> {
        use crate::entity_graph::EntityRecord;
        use crate::entity_graph::RelationRecord;
        use crate::store::schema;

        let rtx = self.db_handle().begin_read()?;
        let mut entities: Vec<EntityRecord> = Vec::new();
        if let Ok(t) = rtx.open_table(schema::ENTITY) {
            for row in t.iter()? {
                let (_, v) = row?;
                entities.push(bincode::deserialize(v.value())?);
            }
        }
        let mut relations: Vec<RelationRecord> = Vec::new();
        if let Ok(t) = rtx.open_table(schema::RELATION) {
            for row in t.iter()? {
                let (_, v) = row?;
                relations.push(Self::deserialize_relation(v.value())?);
            }
        }
        Ok((entities, relations))
    }

    /// Read one `RELATION` row, tolerating a row written before `kind` existed (spec-33).
    ///
    /// `bincode` is positional: a row serialised from the five-field `RelationRecord` cannot be read as the
    /// six-field one, and a corpus graph built yesterday would refuse to load — an upgrade that breaks the
    /// store it is meant to open. The legacy shape is read through a five-field mirror and the kind becomes
    /// `related`, which is what it was.
    fn deserialize_relation(bytes: &[u8]) -> Result<crate::entity_graph::RelationRecord> {
        use crate::entity_graph::RelationRecord;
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

    /// `amem entity-graph status` (spec-12 R5): counts PLUS corpus coverage,
    /// all read from the tables. `items_with_entity` is the union of every
    /// entity's `items` field (each entity already carries the item keys it
    /// was extracted from); `items_total` is the live `ITEMS` row count —
    /// the same source `list_all_keys` reads, so coverage is measured
    /// against the corpus the service actually serves, not a cache file.
    pub fn entity_graph_status(&self) -> Result<crate::entity_graph_io::EntityGraphStatus> {
        use std::collections::HashSet;

        let (entities, _relations) = self.dump_entity_graph()?;
        let isolated_entities = entities.iter().filter(|e| e.relation_degree == 0).count();
        let items_with_entity: HashSet<&str> = entities
            .iter()
            .flat_map(|e| e.items.iter().map(|s| s.as_str()))
            .collect();
        let counts = self.entity_graph_counts()?;
        let items_total = self.list_all_keys()?.len();
        Ok(crate::entity_graph_io::EntityGraphStatus {
            entities: counts.entities,
            relations: counts.relations,
            isolated_entities,
            items_with_entity: items_with_entity.len(),
            items_total,
        })
    }

    // ------------------------------------------------------------------------------------------
    // Code graph (spec-33). Files, symbols and typed relations indexed from a codebase, kept in
    // the SAME ENTITY/RELATION tables as the corpus graph so any session answers from one place.
    // ------------------------------------------------------------------------------------------

    /// The composite `CODE_FILES` key: `repo\0path` (F5, 2026-12-15).
    ///
    /// Keyed WITHOUT the repo, two repos with the same relative path (`crates/core/src/lib.rs`) shared one row, and
    /// indexing repo B overwrote repo A's facts; the same path in two codebases collided in the graph too. The NUL
    /// separator cannot appear in a path, so `repo\0path` is unambiguous and a prefix scan isolates one repo.
    pub fn code_file_key(repo: &str, path: &str) -> String {
        format!("{repo}\0{path}")
    }

    /// Every indexed file's state for ONE repo, by repo-relative path.
    /// OPS-020: every relation whose `source` or `target` is not an entity key in the store, as
    /// `(kind, source, target)` — the stored graph's own integrity check (nothing else looked at this:
    /// the only dangling counter lived in the corpus builder, not in the store).
    pub fn dangling_relations(&self) -> Result<Vec<(String, String, String)>> {
        use crate::entity_graph::RelationRecord;
        use crate::store::schema;
        let rtx = self.db_handle().begin_read()?;
        let et = rtx.open_table(schema::ENTITY)?;
        let rt = rtx.open_table(schema::RELATION)?;
        let mut out = Vec::new();
        for row in rt.iter()? {
            let (_, v) = row?;
            let Ok(rec) = bincode::deserialize::<RelationRecord>(v.value()) else {
                out.push(("undecodable".to_string(), String::new(), String::new()));
                continue;
            };
            let src_ok = et.get(rec.source.as_str())?.is_some();
            let tgt_ok = et.get(rec.target.as_str())?.is_some();
            if !src_ok || !tgt_ok {
                out.push((rec.kind, rec.source, rec.target));
            }
        }
        Ok(out)
    }

    /// Rebuild the `mentions` bridge from the store as it is now: every corpus entity whose normalised name
    /// equals the last path segment of a CODE_SYMBOL gets a `mentions` edge. The server calls this after a
    /// code-index apply; the local `amem index --data-dir` path has no memory layer, so it calls it here.
    #[cfg(feature = "code-index")]
    pub fn rebuild_mentions(&self) -> Result<usize> {
        let (entities, _relations) = self.dump_entity_graph()?;
        let code_symbols: Vec<crate::entity_graph::EntityRecord> = entities
            .iter()
            .filter(|e| e.entity_type == "CODE_SYMBOL")
            .cloned()
            .collect();
        let corpus: Vec<crate::entity_graph::EntityRecord> = entities
            .iter()
            .filter(|e| !e.entity_type.starts_with("CODE_"))
            .cloned()
            .collect();
        let edges = crate::code_index::mentions_for(&corpus, &code_symbols);
        self.replace_mentions(&edges)
    }

    /// Delete every code row this repo owns: its `CODE_*` entities, every relation touching one of them,
    /// and its `CODE_FILES` states. Used to repair a store whose ownership was lost (a state that could not
    /// be read put every row it owned out of reach of the delta write, 2026-12-16). Returns rows removed.
    #[cfg(feature = "code-index")]
    pub fn purge_code_repo(&self, repo: &str) -> Result<usize> {
        use crate::entity_graph::{EntityRecord, RELATION_KIND_CALLS};
        use crate::store::schema;
        use redb::ReadableMultimapTable;
        let wtx = self.db_handle().begin_write()?;
        let mut removed = 0usize;
        {
            let mut et = wtx.open_table(schema::ENTITY)?;
            let mut rt = wtx.open_table(schema::RELATION)?;
            let mut re = wtx.open_multimap_table(schema::RELATION_BY_ENTITY)?;
            let mut cf = wtx.open_table(schema::CODE_FILES)?;
            let mut eti = wtx.open_multimap_table(schema::ENTITY_BY_ITEM)?;
            let prefix = format!("{repo}:");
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
            let _ = RELATION_KIND_CALLS;
            let mut rel_ids: Vec<String> = Vec::new();
            for key in &keys {
                for id in re.get(key.as_str())? {
                    rel_ids.push(id?.value().to_string());
                }
            }
            rel_ids.sort();
            rel_ids.dedup();
            for id in &rel_ids {
                if let Ok(Some(v)) = rt.remove(id.as_str())
                    && let Ok(rec) =
                        bincode::deserialize::<crate::entity_graph::RelationRecord>(v.value())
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
            let file_prefix = format!("{repo}\0");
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

    #[cfg(feature = "code-index")]
    pub fn code_files_for_repo(
        &self,
        repo: &str,
    ) -> Result<std::collections::BTreeMap<String, crate::code_index::CodeFileState>> {
        use crate::store::schema;
        let rtx = self.db_handle().begin_read()?;
        let mut out = std::collections::BTreeMap::new();
        let prefix = format!("{repo}\0");
        if let Ok(t) = rtx.open_table(schema::CODE_FILES) {
            for row in t.iter()? {
                let (k, v) = row?;
                let key = k.value();
                let Some(rel) = key.strip_prefix(&prefix) else {
                    continue;
                };
                let state = crate::code_index::decode_code_file_state(v.value())?;
                out.insert(rel.to_string(), state);
            }
        }
        Ok(out)
    }

    /// O5 (Opus full-codebase review 2026-12-16): the digest of the repo's last applied file tree
    /// `(path, sha256, extractor)` list, kept in the META table so a no-op remote POST can return
    /// before the CODE_FILES scan, decode and graph build.
    pub fn code_repo_digest(&self, repo: &str) -> Result<Option<String>> {
        use crate::store::schema;
        let rtxn = self.db_handle().begin_read()?;
        let meta = rtxn.open_table(schema::META)?;
        let key = format!("code_digest/{repo}");
        Ok(meta
            .get(key.as_str())?
            .map(|v| String::from_utf8_lossy(v.value()).into_owned()))
    }
}
