/// Keep only the corpus graph: drop `CODE_*` entities and the code/`mentions` relations (they belong to
/// the code index and are owned by its own delta writer). Used by `import_graph` so a drained copy's
/// corpus graph can be written into the live store without touching the live code graph.
fn corpus_only(
    entities: &[crate::entity_graph::EntityRecord],
    relations: &[crate::entity_graph::RelationRecord],
) -> (
    Vec<crate::entity_graph::EntityRecord>,
    Vec<crate::entity_graph::RelationRecord>,
) {
    use crate::entity_graph::{
        RELATION_KIND_CALLS, RELATION_KIND_CASE_OF, RELATION_KIND_CONTAINS, RELATION_KIND_IMPORTS,
        RELATION_KIND_MENTIONS,
    };
    let ents: Vec<_> = entities
        .iter()
        .filter(|e| !e.entity_type.starts_with("CODE_"))
        .cloned()
        .collect();
    let rels: Vec<_> = relations
        .iter()
        .filter(|r| {
            !matches!(
                r.kind.as_str(),
                RELATION_KIND_CALLS
                    | RELATION_KIND_CASE_OF
                    | RELATION_KIND_CONTAINS
                    | RELATION_KIND_IMPORTS
                    | RELATION_KIND_MENTIONS
            )
        })
        .cloned()
        .collect();
    (ents, rels)
}

/// Write the CORPUS entity graph of store `from_dir` into the store `to_dir` (NEED-003 / the full
/// drain): read the drained copy's graph, keep corpus rows only, and replace the corpus side of the
/// target (DEF-024: code rows and the `mentions` bridge are kept/rebuilt by `replace_entity_graph`).
/// The target must not be open by the service (single-writer redb): the caller stops it first.
pub fn import_graph(from_dir: &Path, to_dir: &Path) -> Result<crate::entity_graph_io::GraphCounts> {
    let source = RedbStore::open(from_dir)?;
    let (entities, relations) = source.dump_entity_graph()?;
    drop(source);
    let (ents, rels) = corpus_only(&entities, &relations);
    let target = RedbStore::open(to_dir)?;
    target.replace_entity_graph(&ents, &rels)
}

/// The drain: lease → idle gate → pending KNOWLEDGE items → extraction (resumable cache) → incremental
/// merge into the stored graph. `limit == 0` means every pending item.
pub async fn drain(
    data_dir: &Path,
    cache: &Path,
    limit: usize,
    idle_secs: u64,
    concurrency: usize,
) -> Result<DrainReport> {
    let lease_path = data_dir.join("maintenance.lock");
    let lease = Lease::acquire(&lease_path)?;
    let _heartbeat = lease.start_heartbeat();
    let _lease = lease;
    let db_path = data_dir.join("agent-memory.redb");
    if let Some(age) = age_secs(&db_path)
        && age < idle_secs
    {
        return Err(Error::InvalidConfig(format!(
            "not idle: store written {age}s ago (idle gate {idle_secs}s)"
        )));
    }
    let mut cfg = LlmConfig::load_from_dir(data_dir)?.ok_or_else(|| {
        Error::InvalidConfig(format!(
            "no llm-config.json in {} — the dren needs an LLM (NEED-003)",
            data_dir.display()
        ))
    })?;
    cfg.max_concurrent = concurrency.max(1);
    if !cfg.has_api_key() {
        return Err(Error::InvalidConfig(format!(
            "no LLM API key: set {} or put one in llm-config.json",
            LlmConfig::API_KEY_ENV
        )));
    }
    let client = Arc::new(OllamaClient::new(cfg)?);
    let prompt_builder = Arc::new(PromptBuilder::new(
        EXTRACTION_ENTITY_TYPES
            .iter()
            .map(|s| s.to_string())
            .collect(),
    ));

    let store = RedbStore::open(data_dir)?;
    // Done = extracted ok in the cache OR already covered by an entity of the stored graph: an item
    // the graph already covers was paid for once and must not be paid for again just because its cache
    // line lives elsewhere (or predates the cache file).
    let mut done = ok_keys(cache);
    if let Ok((ents, _rels)) = store.dump_entity_graph() {
        for e in ents {
            for it in e.items {
                done.insert(it);
            }
        }
    }
    let keys = store.list_all_keys()?;
    let pending_keys = pending_knowledge(&keys, &done, limit);
    let mut report = DrainReport {
        pending: pending_keys.len(),
        ..Default::default()
    };
    if pending_keys.is_empty() {
        return Ok(report);
    }
    let items: Vec<(String, String)> = store
        .get_items_batch(&pending_keys)?
        .into_iter()
        .flatten()
        .map(|i| (i.key, i.content))
        .collect();
    report.processed = items.len();
    let (recs, errors) = extract_items(client, prompt_builder, &items, concurrency, cache).await?;
    report.ok = recs.len();
    report.errors = errors;
    if !recs.is_empty() {
        let (e, r) = merge_into_store(&store, &recs)?;
        report.graph_entities = e;
        report.graph_relations = r;
        report.wrote_graph = true;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "amem-maint-{name}-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&d).expect("tmp");
        d
    }

    #[test]
    fn the_lease_is_exclusive_and_released_on_drop() {
        let d = tmp("lease");
        let path = d.join("maintenance.lock");
        let first = Lease::acquire(&path).expect("first acquire");
        let second = Lease::acquire(&path);
        assert!(
            second.is_err(),
            "a second runner must be refused while the lease is held"
        );
        drop(first);
        let third = Lease::acquire(&path).expect("after drop the lease is free");
        drop(third);
    }

    #[test]
    fn a_stale_lease_is_taken_over() {
        let d = tmp("stale");
        let path = d.join("maintenance.lock");
        std::fs::write(&path, b"pid=1\n").expect("write");
        let f = std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open");
        let old =
            std::time::SystemTime::now() - std::time::Duration::from_secs(LEASE_TTL_SECS + 60);
        f.set_modified(old).expect("set mtime");
        drop(f);
        let lease = Lease::acquire(&path).expect("a stale lease is taken over");
        drop(lease);
    }

    #[test]
    fn pending_knowledge_skips_telemetry_and_cached_keys() {
        let keys: Vec<String> = vec![
            "workspace/activity/ledger/20261216/call_1".into(),
            "workspace/decisions/a".into(),
            "workspace/decisions/b".into(),
            "item/pi".into(),
        ];
        let mut done = std::collections::HashSet::new();
        done.insert("workspace/decisions/a".to_string());
        let p = pending_knowledge(&keys, &done, 10);
        assert_eq!(p, vec!["workspace/decisions/b", "item/pi"]);
        let limited = pending_knowledge(&keys, &done, 1);
        assert_eq!(limited, vec!["workspace/decisions/b"]);
        let none = pending_knowledge(&keys, &done, 0);
        assert_eq!(none.len(), 2, "limit 0 means every pending item");
    }

    #[test]
    fn corpus_only_drops_code_entities_and_code_relations() {
        use crate::entity_graph::{EntityRecord, RelationRecord};
        let ents = vec![
            EntityRecord {
                name: "Pi".into(),
                entity_type: "TOOL".into(),
                ..Default::default()
            },
            EntityRecord {
                name: "demo-repo:crates/demo-repo/src/x.rs".into(),
                entity_type: "CODE_FILE".into(),
                ..Default::default()
            },
        ];
        let rels = vec![
            RelationRecord {
                source: "pi".into(),
                target: "ollama".into(),
                description: "uses".into(),
                kind: "related".into(),
                ..Default::default()
            },
            RelationRecord {
                source: "a".into(),
                target: "b".into(),
                description: "calls".into(),
                kind: "calls".into(),
                ..Default::default()
            },
            RelationRecord {
                source: "a".into(),
                target: "b".into(),
                description: "mentions".into(),
                kind: "mentions".into(),
                ..Default::default()
            },
        ];
        let (e, r) = corpus_only(&ents, &rels);
        assert_eq!(e.len(), 1, "only the corpus entity survives");
        assert_eq!(e[0].name, "Pi");
        assert_eq!(r.len(), 1, "only the related relation survives");
        assert_eq!(r[0].kind, "related");
    }
}
