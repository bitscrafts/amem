//! An in-memory snapshot of the materialised entity graph (spec-34 / Opus Q7 #1).
//!
//! Why this exists: every reader of the entity graph used to call `dump_entity_graph()` — a full
//! scan of `ENTITY` and `RELATION` with a bincode decode of every row — **per request**. Measured
//! 2026-12-15 on the live store (42 660 items, 170 topics): graph-context 0.89 s, graph-lane 0.76 s,
//! node 0.22 s, against 0.031 s for search; the Hermes hook pays ~1.3 s of graph time on every LLM
//! call.
//!
//! The graph is read-only between loads (`replace_entity_graph` rewrites it in one transaction and
//! the service restarts, or `reload` swaps the snapshot), so the dump can be decoded ONCE at boot
//! and answered from memory. Nothing about the answers changes: the same `EntityRecord` and
//! `RelationRecord` slices go to the same pure functions (`entity_reader`,
//! `entity_graph_nav`, `graph_retrieval`).
//!
//! A snapshot is immutable; a reload builds a new one and swaps the whole thing, so a reader never
//! sees a half-rebuilt graph.

use std::collections::HashMap;

use crate::entity_graph::{EntityRecord, RelationRecord, graph_key};

/// Immutable view of `ENTITY` + `RELATION`, with the lookups the readers need.
#[derive(Debug, Default, Clone)]
pub struct EntityGraphSnapshot {
    entities: Vec<EntityRecord>,
    relations: Vec<RelationRecord>,
    /// Corpora view (F8, 2026-12-15): everything that is NOT a `CODE_*` node and every `related` edge.
    ///
    /// The code graph lives in the same tables ("grafo no grafo"), but the corpus readers — the Hermes hook's
    /// graph-context and graph-lane, the topic index — must not start injecting code symbols or code edges because
    /// someone indexed a repository: that would be a ranking/injection change with no measurement. The navigation
    /// readers (`node`, `path`) see the whole graph.
    corpus_entities: Vec<EntityRecord>,
    corpus_relations: Vec<RelationRecord>,
    /// Precomputed token sets of `corpus_entities`, same order (NEED-011): a query matches tokens instead
    /// of re-normalising and re-splitting every entity per request.
    corpus_tokens: Vec<crate::entity_reader::EntityTokens>,
    /// Adjacency over `corpus_relations` (NEED-012): built once at boot so a graph-lane request skips
    /// rebuilding it from every relation.
    corpus_adj: crate::graph_retrieval::Adjacency,
    /// O4: normalised corpus entity name -> index into `corpus_entities` (the graph-lane's by_key
    /// lookup without rebuilding a map per request).
    corpus_by_key: HashMap<String, usize>,
    /// Normalised entity name → index into `entities`.
    by_name: HashMap<String, usize>,
    /// Item key → entity indexes that cite it (mirrors `ENTITY_BY_ITEM`, built from the dump).
    by_item: HashMap<String, Vec<usize>>,
    /// Which load produced this snapshot (1-based; 0 for the empty one).
    generation: u64,
    /// How long the dump + index took, for the boot log.
    build_ms: u128,
}

impl EntityGraphSnapshot {
    /// The empty graph: what a fresh store has, and what readers see before the first load.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Build from a dump. `generation` is stamped so a caller can tell one load from the next.
    pub fn from_dump(
        entities: Vec<EntityRecord>,
        relations: Vec<RelationRecord>,
        generation: u64,
    ) -> Self {
        let mut by_name = HashMap::with_capacity(entities.len());
        let mut by_item: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, e) in entities.iter().enumerate() {
            by_name.insert(graph_key(&e.name), i);
            for item in &e.items {
                by_item.entry(item.clone()).or_default().push(i);
            }
        }
        let corpus_entities: Vec<EntityRecord> = entities
            .iter()
            .filter(|e| !e.entity_type.starts_with("CODE_"))
            .cloned()
            .collect();
        let corpus_relations: Vec<RelationRecord> = relations
            .iter()
            .filter(|r| r.kind == crate::entity_graph::RELATION_KIND_RELATED)
            .cloned()
            .collect();
        let corpus_tokens: Vec<crate::entity_reader::EntityTokens> = corpus_entities
            .iter()
            .map(crate::entity_reader::entity_tokens)
            .collect();
        let corpus_adj =
            crate::graph_retrieval::build_adjacency(&corpus_entities, &corpus_relations);
        let corpus_by_key: HashMap<String, usize> = corpus_entities
            .iter()
            .enumerate()
            .map(|(i, e)| (graph_key(&e.name), i))
            .collect();
        Self {
            entities,
            relations,
            corpus_entities,
            corpus_relations,
            corpus_tokens,
            corpus_adj,
            corpus_by_key,
            by_name,
            by_item,
            generation,
            build_ms: 0,
        }
    }

    /// Stamp the build cost measured by the loader.
    pub fn with_build_ms(mut self, ms: u128) -> Self {
        self.build_ms = ms;
        self
    }

    pub fn entities(&self) -> &[EntityRecord] {
        &self.entities
    }

    pub fn relations(&self) -> &[RelationRecord] {
        &self.relations
    }

    /// The corpus graph only: entities that are not `CODE_*`, relations that are `related`.
    pub fn corpus_entities(&self) -> &[EntityRecord] {
        &self.corpus_entities
    }

    pub fn corpus_relations(&self) -> &[RelationRecord] {
        &self.corpus_relations
    }

    /// Token sets of `corpus_entities`, aligned by index.
    pub fn corpus_tokens(&self) -> &[crate::entity_reader::EntityTokens] {
        &self.corpus_tokens
    }

    /// Adjacency of the corpus relations, built once at boot (NEED-012).
    pub fn corpus_adjacency(&self) -> &crate::graph_retrieval::Adjacency {
        &self.corpus_adj
    }

    /// O4: normalised corpus name -> index in `corpus_entities()`.
    pub fn corpus_by_key(&self) -> &HashMap<String, usize> {
        &self.corpus_by_key
    }

    pub fn entity(&self, name: &str) -> Option<&EntityRecord> {
        self.by_name
            .get(&graph_key(name))
            .map(|&i| &self.entities[i])
    }

    /// Entities that cite `item_key` (an item's own entities, if any).
    pub fn entities_for_item(&self, item_key: &str) -> Vec<&EntityRecord> {
        self.by_item
            .get(item_key)
            .map(|idx| idx.iter().map(|&i| &self.entities[i]).collect())
            .unwrap_or_default()
    }

    pub fn len(&self) -> usize {
        self.entities.len()
    }

    pub fn relation_count(&self) -> usize {
        self.relations.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn build_ms(&self) -> u128 {
        self.build_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ent(name: &str, items: &[&str]) -> EntityRecord {
        EntityRecord {
            name: name.to_string(),
            entity_type: "CONCEPT".to_string(),
            description: String::new(),
            items: items.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn lookups_match_the_dump() {
        let entities = vec![ent("Gate", &["a/1"]), ent("redb", &["b/2", "c/3"])];
        let relations = vec![];
        let snap = EntityGraphSnapshot::from_dump(entities.clone(), relations, 1);
        assert_eq!(snap.len(), 2);
        assert_eq!(snap.generation(), 1);
        assert!(
            snap.entity("gate").is_some(),
            "lookup is normalised like the store key"
        );
        assert!(snap.entity("GATE").is_some());
        assert!(snap.entity("nope").is_none());
        assert_eq!(snap.entities_for_item("b/2").len(), 1);
        assert_eq!(snap.entities_for_item("b/2")[0].name, "redb");
        assert!(snap.entities_for_item("missing").is_empty());
        assert!(!snap.is_empty());
        assert!(EntityGraphSnapshot::empty().is_empty());
    }
}
