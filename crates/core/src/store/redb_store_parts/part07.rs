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

    /// Store the repo's tree digest (see [`Self::code_repo_digest`]).
    pub fn set_code_repo_digest(&self, repo: &str, digest: &str) -> Result<()> {
        use crate::store::schema;
        let wtx = self.db_handle().begin_write()?;
        {
            let mut meta = wtx.open_table(schema::META)?;
            let key = format!("code_digest/{repo}");
            meta.insert(key.as_str(), digest.as_bytes())?;
        }
        wtx.commit()?;
        Ok(())
    }

    /// Apply a code-graph DELTA in one transaction (spec-33).
    ///
    /// The first version scanned `ENTITY` and `RELATION` for code-owned rows and rewrote them all; measured on
    /// `demo-repo` (316 files, 3 918 defs, 9 364 edges) that write cost **3.3 s** for a one-file edit, against a bar
    /// of 2 × 1 022 ms. This one deletes and inserts only the rows the caller says changed, so a one-file edit
    /// writes the delta and a no-file edit writes nothing (the caller skips the call entirely).
    ///
    /// **No `ITEMS` rows are written** (F7, 2026-12-15): an item written raw here would bypass every index and the
    /// vector table, and a `Global` item can surface in every topic's search — a ranking change nobody measured. The
    /// graph and `CODE_FILES` carry the code facts; `delete_items` still removes rows an earlier version wrote.
    ///
    /// `delete_entities` are normalised entity keys, `delete_relations` relation ids from `RelationRecord::edge_id`,
    /// `delete_items` item keys, `delete_files` repo-relative paths whose `CODE_FILES` row must go. The corpus graph
    /// — `related` edges and their entities — is never in any of these lists.
    #[allow(clippy::too_many_arguments)]
    #[cfg(feature = "code-index")]
    pub fn apply_code_graph_delta(
        &self,
        repo: &str,
        delete_entities: &[String],
        delete_relations: &[String],
        delete_items: &[String],
        delete_files: &[String],
        entities: &[crate::entity_graph::EntityRecord],
        relations: &[crate::entity_graph::RelationRecord],
        states: &std::collections::BTreeMap<String, crate::code_index::CodeFileState>,
    ) -> Result<()> {
        use crate::entity_graph::RelationRecord;
        use crate::store::schema;

        let wtx = self.db_handle().begin_write()?;
        {
            let mut et = wtx.open_table(schema::ENTITY)?;
            let mut ib = wtx.open_multimap_table(schema::ENTITY_BY_ITEM)?;
            for key in delete_entities {
                if let Ok(Some(old)) = et.remove(key.as_str())
                    && let Ok(rec) =
                        bincode::deserialize::<crate::entity_graph::EntityRecord>(old.value())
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
                if let Ok(Some(old)) = rt.remove(id.as_str())
                    && let Ok(rec) =
                        bincode::deserialize::<crate::entity_graph::RelationRecord>(old.value())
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
        if !delete_items.is_empty() {
            let mut it = wtx.open_table(schema::ITEMS)?;
            for key in delete_items {
                let _ = it.remove(key.as_str());
            }
        }
        {
            let mut cf = wtx.open_table(schema::CODE_FILES)?;
            for path in delete_files {
                let key = Self::code_file_key(repo, path);
                let _ = cf.remove(key.as_str());
            }
            for (path, state) in states {
                let key = Self::code_file_key(repo, path);
                cf.insert(
                    key.as_str(),
                    crate::code_index::encode_code_file_state(state)?.as_slice(),
                )?;
            }
        }
        wtx.commit()?;
        Ok(())
    }

    /// Replace every `mentions` edge in one transaction (NEED-010): the bridge from a corpus entity to the
    /// code symbol it names. Called after a code-index run; idempotent because the old set is deleted first.
    /// Returns the number of edges written.
    pub fn replace_mentions(&self, edges: &[crate::entity_graph::RelationRecord]) -> Result<usize> {
        use crate::entity_graph::{RELATION_KIND_MENTIONS, RelationRecord};
        use crate::store::schema;
        let wtx = self.db_handle().begin_write()?;
        {
            let mut rt = wtx.open_table(schema::RELATION)?;
            let mut re = wtx.open_multimap_table(schema::RELATION_BY_ENTITY)?;
            let mut doomed: Vec<(String, String, String)> = Vec::new();
            for row in rt.iter()? {
                let (k, v) = row?;
                if let Ok(rec) = bincode::deserialize::<RelationRecord>(v.value())
                    && rec.kind == RELATION_KIND_MENTIONS
                {
                    doomed.push((k.value().to_string(), rec.source, rec.target));
                }
            }
            for (id, source, target) in doomed {
                let _ = rt.remove(id.as_str());
                let _ = re.remove(source.as_str(), id.as_str());
                let _ = re.remove(target.as_str(), id.as_str());
            }
            for e in edges {
                let id = RelationRecord::edge_id(&e.source, &e.target, &e.description, &e.kind);
                rt.insert(id.as_str(), bincode::serialize(e)?.as_slice())?;
                re.insert(e.source.as_str(), id.as_str())?;
                re.insert(e.target.as_str(), id.as_str())?;
            }
        }
        wtx.commit()?;
        Ok(edges.len())
    }

    /// Read the entity graph's size straight from the tables.
    pub fn entity_graph_counts(&self) -> Result<crate::entity_graph_io::GraphCounts> {
        use crate::store::schema;
        let rtx = self.db_handle().begin_read()?;
        let entities = match rtx.open_table(schema::ENTITY) {
            Ok(t) => t.len().unwrap_or(0) as usize,
            Err(_) => 0,
        };
        let relations = match rtx.open_table(schema::RELATION) {
            Ok(t) => t.len().unwrap_or(0) as usize,
            Err(_) => 0,
        };
        Ok(crate::entity_graph_io::GraphCounts {
            entities,
            relations,
        })
    }

    /// The dual-level reader's data step: from a set of hit items, return the
    /// entities they mention plus one hop of relations around them.
    ///
    /// Deliberately NOT a query rewriter. It returns CONTEXT — typed entities
    /// with descriptions, and the relations between them — for a caller to add
    /// to an answer. The lexical lane failed its harm gate by appending terms to
    /// a BM25 query; nothing here touches the query.
    ///
    /// An empty or absent graph returns an empty expansion rather than an error:
    /// the reader must work with the feature half-built.
    pub fn expand_entity_graph(
        &self,
        item_keys: &[String],
        hop_limit: usize,
    ) -> Result<crate::entity_graph_io::Expansion> {
        use crate::entity_graph::EntityRecord;
        use crate::entity_graph::RelationRecord;
        use crate::entity_graph_io::Expansion;
        use crate::store::schema;
        use std::collections::HashSet;

        let keys = crate::entity_graph_io::dedup_keys(item_keys);
        let empty = || Expansion {
            seed_items: keys.clone(),
            ..Default::default()
        };

        let rtx = self.db_handle().begin_read()?;

        // 1. entities mentioned by the hit items.
        let mut seed: HashSet<String> = HashSet::new();
        {
            let ib = match rtx.open_multimap_table(schema::ENTITY_BY_ITEM) {
                Ok(t) => t,
                Err(_) => return Ok(empty()),
            };
            for k in &keys {
                if let Ok(vals) = ib.get(k.as_str()) {
                    for v in vals.flatten() {
                        seed.insert(v.value().to_string());
                    }
                }
            }
        }
        if seed.is_empty() {
            return Ok(empty());
        }

        // 2. relations attached to a seed entity, resolved to records. The
        //    endpoints of those relations are the one hop.
        let mut relations: Vec<RelationRecord> = Vec::new();
        let mut endpoints: HashSet<String> = HashSet::new();
        {
            let rt = match rtx.open_table(schema::RELATION) {
                Ok(t) => t,
                Err(_) => return Ok(empty()),
            };
            let re = match rtx.open_multimap_table(schema::RELATION_BY_ENTITY) {
                Ok(t) => t,
                Err(_) => return Ok(empty()),
            };
            let mut seen_ids: HashSet<String> = HashSet::new();
            for e in &seed {
                if let Ok(vals) = re.get(e.as_str()) {
                    for v in vals.flatten().take(hop_limit) {
                        let id = v.value().to_string();
                        if !seen_ids.insert(id.clone()) {
                            continue;
                        }
                        if let Ok(Some(bytes)) = rt.get(id.as_str()) {
                            let rel: RelationRecord = bincode::deserialize(bytes.value())?;
                            endpoints.insert(rel.source.clone());
                            endpoints.insert(rel.target.clone());
                            relations.push(rel);
                        }
                    }
                }
            }
        }

        // 3. resolve seed + endpoints to records, dropping (and counting)
        //    entities with no description: a hop that adds no knowledge is not
        //    worth taking, and silently keeping it is how the lexical lane's
        //    numbers looked meaningful while adding nothing.
        let mut wanted: HashSet<String> = seed.clone();
        wanted.extend(endpoints.iter().cloned());
        let mut entities: Vec<EntityRecord> = Vec::new();
        let mut undescribed_skipped = 0usize;
        {
            let et = match rtx.open_table(schema::ENTITY) {
                Ok(t) => t,
                Err(_) => return Ok(empty()),
            };
            for k in &wanted {
                if let Ok(Some(bytes)) = et.get(k.as_str()) {
                    let rec: EntityRecord = bincode::deserialize(bytes.value())?;
                    if rec.is_described() {
                        entities.push(rec);
                    } else {
                        undescribed_skipped += 1;
                    }
                }
            }
        }

        // Deterministic ordering: most-connected entities first, then name; for
        // relations, strongest first, then source. Determinism matters because
        // two runs over the same store must produce the same answer.
        entities.sort_by(|a, b| {
            b.relation_degree
                .cmp(&a.relation_degree)
                .then_with(|| a.name.cmp(&b.name))
        });
        relations.sort_by(|a, b| {
            b.strength
                .partial_cmp(&a.strength)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.source.cmp(&b.source))
                .then_with(|| a.target.cmp(&b.target))
        });

        Ok(Expansion {
            entities,
            relations,
            seed_items: keys,
            undescribed_skipped,
        })
    }
}
