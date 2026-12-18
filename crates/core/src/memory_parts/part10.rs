// spec-51 (DEF-067B): the code graph lives in its own redb (`code.redb`, opened alongside the
// main store). This part owns the boot-time open + one-time migration and the merged graph dump
// every reader sees, so all navigation/code queries answer from ONE in-memory snapshot.

#[cfg(feature = "code-index")]
fn open_code_store_and_migrate(
    data_dir: &std::path::Path,
    store: &RedbStore,
) -> Result<std::sync::Arc<crate::store::code_store::CodeRedbStore>> {
    let started = std::time::Instant::now();
    let code = std::sync::Arc::new(crate::store::code_store::CodeRedbStore::open(data_dir)?);
    let report = crate::store::code_migration::migrate_code_rows(store, &code)?;
    if report.entities + report.relations + report.files > 0 {
        tracing::info!(
            entities = report.entities,
            relations = report.relations,
            files = report.files,
            digests = report.digests,
            ms = started.elapsed().as_millis(),
            "code graph split out of the main store into code.redb (spec-51)"
        );
    }
    Ok(code)
}

#[cfg(feature = "code-index")]
fn load_entity_graph_merged(
    store: &RedbStore,
    code: &crate::store::code_store::CodeRedbStore,
) -> Result<(
    Vec<crate::entity_graph::EntityRecord>,
    Vec<crate::entity_graph::RelationRecord>,
)> {
    let (mut entities, mut relations) = store.dump_entity_graph()?;
    let (code_entities, code_relations) = code.dump_graph()?;
    entities.extend(code_entities);
    relations.extend(code_relations);
    Ok((entities, relations))
}

#[cfg(feature = "code-index")]
impl AgentMemory {
    /// Every entity/relation row the service serves: the main store's corpus graph plus the
    /// code graph from `code.redb`. `mentions` edges live in the main store and join the two.
    fn dump_entity_graph_all(
        &self,
    ) -> Result<(
        Vec<crate::entity_graph::EntityRecord>,
        Vec<crate::entity_graph::RelationRecord>,
    )> {
        load_entity_graph_merged(&self.store, &self.code)
    }
}
