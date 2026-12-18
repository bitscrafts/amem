//! spec-51 (DEF-067B): the code-graph store seam — the one interface the code indexer and its
//! callers use to read and write code rows. Implemented by [`CodeRedbStore`] (the separate
//! `code.redb`) and, for tests and the legacy single-store layout, by `RedbStore`.

#![cfg(feature = "code-index")]

use std::collections::BTreeMap;

use crate::entity_graph::{EntityRecord, RelationRecord};
use crate::error::Result;

pub trait CodeGraphStore: Send + Sync {
    /// Every indexed file's state for ONE repo, by repo-relative path.
    fn code_files_for_repo(
        &self,
        repo: &str,
    ) -> Result<BTreeMap<String, crate::code_index::CodeFileState>>;
    /// Digest of the repo's last applied file tree (`code_digest/<repo>`).
    fn code_repo_digest(&self, repo: &str) -> Result<Option<String>>;
    fn set_code_repo_digest(&self, repo: &str, digest: &str) -> Result<()>;
    /// Apply a code-graph delta in one transaction. `delete_items` is accepted for callers built
    /// against the legacy layout and ignored by a store that owns no items.
    #[allow(clippy::too_many_arguments)]
    fn apply_code_graph_delta(
        &self,
        repo: &str,
        delete_entities: &[String],
        delete_relations: &[String],
        delete_items: &[String],
        delete_files: &[String],
        entities: &[EntityRecord],
        relations: &[RelationRecord],
        states: &BTreeMap<String, crate::code_index::CodeFileState>,
    ) -> Result<()>;
    /// Delete every code row one repo owns (repair path). Returns rows removed.
    fn purge_code_repo(&self, repo: &str) -> Result<usize>;
}

impl CodeGraphStore for crate::store::RedbStore {
    fn code_files_for_repo(
        &self,
        repo: &str,
    ) -> Result<BTreeMap<String, crate::code_index::CodeFileState>> {
        crate::store::RedbStore::code_files_for_repo(self, repo)
    }
    fn code_repo_digest(&self, repo: &str) -> Result<Option<String>> {
        crate::store::RedbStore::code_repo_digest(self, repo)
    }
    fn set_code_repo_digest(&self, repo: &str, digest: &str) -> Result<()> {
        crate::store::RedbStore::set_code_repo_digest(self, repo, digest)
    }
    fn apply_code_graph_delta(
        &self,
        repo: &str,
        delete_entities: &[String],
        delete_relations: &[String],
        delete_items: &[String],
        delete_files: &[String],
        entities: &[EntityRecord],
        relations: &[RelationRecord],
        states: &BTreeMap<String, crate::code_index::CodeFileState>,
    ) -> Result<()> {
        crate::store::RedbStore::apply_code_graph_delta(
            self,
            repo,
            delete_entities,
            delete_relations,
            delete_items,
            delete_files,
            entities,
            relations,
            states,
        )
    }
    fn purge_code_repo(&self, repo: &str) -> Result<usize> {
        crate::store::RedbStore::purge_code_repo(self, repo)
    }
}

/// Rebuild the `mentions` bridge (corpus entity -> code symbol) for a split store: corpus
/// entities come from the MAIN store, code symbols from `code.redb`, and the edges are written
/// into the main store (`replace_mentions`). Returns the number of edges written.
pub fn rebuild_mentions_split(
    main: &crate::store::RedbStore,
    code: &crate::store::code_store::CodeRedbStore,
) -> Result<usize> {
    let (main_entities, _main_relations) = main.dump_entity_graph()?;
    let (code_entities, _code_relations) = code.dump_graph()?;
    let code_symbols: Vec<EntityRecord> = code_entities
        .into_iter()
        .filter(|e| e.entity_type == "CODE_SYMBOL")
        .collect();
    let corpus: Vec<EntityRecord> = main_entities
        .into_iter()
        .filter(|e| !e.entity_type.starts_with("CODE_"))
        .collect();
    let edges = crate::code_index::mentions_for(&corpus, &code_symbols);
    main.replace_mentions(&edges)
}
