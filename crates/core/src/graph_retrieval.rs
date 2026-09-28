//! spec-24: the graph must participate in RETRIEVAL, not only in injection.
//!
//! `entity_reader::context_for_query` already turns a query into matched
//! entities with descriptions — but it never returns an ITEM. Every entity
//! already carries `items: Vec<String>` (the item keys it was extracted
//! from, see `entity_graph::EntityRecord`); this module is the first thing
//! that walks that field to answer a query.
//!
//! ## Why a UNION, not an expansion
//!
//! The lexical co-occurrence lane appended expansion terms to the BM25 query
//! and failed its harm gate: 29 items gained, 286 lost (ratio 0.10, bar >=
//! 2) — see `entity_reader`'s module doc. This module NEVER touches a query.
//! It reuses `context_for_query`'s own entity selection (matching, ranking,
//! capping at `ReaderConfig::max_entities`) and unions the `.items` of
//! whatever entities that already-tested function selected, so this module
//! adds no new matching logic and no new false-positive surface of its own.
//! The union can only ADD candidate items; it structurally cannot perturb or
//! remove anything from a caller's separate base retrieval.
//!
//! ## What this does not do
//!
//! Ranking by (entity_count, importance, recency) needs a store lookup per
//! candidate item (importance/timestamp live in `Metadata`, not in
//! `EntityRecord`), so this module stops at the pure, store-free part: the
//! union, deduplicated, with a provisional deterministic order
//! `(entity_count desc, key asc)`. The final rank + store-backed tie-break +
//! cap to `k` is `AgentMemory::graph_lane_retrieve`'s job (`memory.rs`),
//! matching the split `entity_reader::context_for_query` already keeps
//! between "pure ranking over records" and "the store-backed caller".

use std::collections::HashMap;

use crate::entity_graph::{EntityRecord, RelationRecord};
use crate::entity_reader::{self, ReaderConfig};
use crate::types::MemoryItem;

/// One item the graph lane surfaces, before the store-backed final rank.
///
/// `matched_entities` is the R3 "label" requirement: a caller can see WHY
/// this item was surfaced, not just that it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphLaneItem {
    pub key: String,
    /// Names of the matched entities whose `.items` contained this key,
    /// sorted for determinism.
    pub matched_entities: Vec<String>,
    /// `matched_entities.len()`, kept as a field so the ranking rule is
    /// visible without re-deriving it from the vector.
    pub entity_count: usize,
}

/// Walk the `.items` of the entities `entity_reader::context_for_query`
/// selects for `query`, and union them into candidate items.
///
/// Pure function over the records: no store, no I/O — the same shape
/// `context_for_query` itself takes, and for the same reason (trivially
/// testable, deterministic). Does NOT cap to any `k`: the caller ranks
/// further with store-backed importance/recency before capping.
pub fn graph_lane_items(
    query: &str,
    entities: &[EntityRecord],
    relations: &[RelationRecord],
    reader_cfg: ReaderConfig,
) -> Vec<GraphLaneItem> {
    let ctx = entity_reader::context_for_query(query, entities, relations, reader_cfg);

    let mut by_key: HashMap<String, Vec<String>> = HashMap::new();
    for c in &ctx.entities {
        for item_key in &c.entity.items {
            by_key
                .entry(item_key.clone())
                .or_default()
                .push(c.entity.name.clone());
        }
    }

    let mut out: Vec<GraphLaneItem> = by_key
        .into_iter()
        .map(|(key, mut matched_entities)| {
            matched_entities.sort();
            matched_entities.dedup();
            let entity_count = matched_entities.len();
            GraphLaneItem {
                key,
                matched_entities,
                entity_count,
            }
        })
        .collect();

    out.sort_by(|a, b| {
        b.entity_count
            .cmp(&a.entity_count)
            .then_with(|| a.key.cmp(&b.key))
    });
    out
}

/// A graph-lane candidate that survived the store lookup (the item still
/// exists — see `AgentMemory::graph_lane_retrieve`'s fail-open contract for
/// archived/evicted keys), with its final store-backed rank inputs attached.
#[derive(Debug, Clone)]
pub struct GraphLaneRetrieved {
    pub item: MemoryItem,
    pub matched_entities: Vec<String>,
    pub entity_count: usize,
}

/// The final rank: more matched entities first, then higher importance, then
/// more recent, then key for determinism — R1's documented rule ("how many
/// matched entities reference the item, then existing importance/recency").
/// `graph_lane_items` above only has `entity_count` to sort on (it is a pure
/// function over graph records, not items); this is the second, store-backed
/// pass that `AgentMemory::graph_lane_retrieve` runs once it has each
/// candidate's `Metadata`.
pub fn rank_retrieved(mut items: Vec<GraphLaneRetrieved>) -> Vec<GraphLaneRetrieved> {
    items.sort_by(|a, b| {
        b.entity_count
            .cmp(&a.entity_count)
            .then_with(|| {
                b.item
                    .metadata
                    .importance
                    .partial_cmp(&a.item.metadata.importance)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| b.item.metadata.timestamp.cmp(&a.item.metadata.timestamp))
            .then_with(|| a.item.key.cmp(&b.item.key))
    });
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity_graph::GraphBuilder;

    /// Two entities: "Pi" (mentioned in item/a and item/b), "Ollama"
    /// (mentioned in item/a and item/c). Querying "pi ollama" must union to
    /// {a, b, c}, with item/a's entity_count == 2 (both entities reference
    /// it) and item/b, item/c at entity_count == 1.
    fn graph() -> (Vec<EntityRecord>, Vec<RelationRecord>) {
        let mut b = GraphBuilder::new();
        b.add_item(
            "item/a",
            &[
                ("Pi".into(), "TOOL".into(), "An agent CLI tool".into()),
                ("Ollama".into(), "TOOL".into(), "An LLM provider".into()),
            ],
            &[],
        );
        b.add_item(
            "item/b",
            &[("Pi".into(), "TOOL".into(), "An agent CLI tool".into())],
            &[],
        );
        b.add_item(
            "item/c",
            &[("Ollama".into(), "TOOL".into(), "An LLM provider".into())],
            &[],
        );
        let (e, r, _) = b.finish();
        (e, r)
    }

    #[test]
    fn union_deduplicates_and_counts_entities_per_item() {
        let (e, r) = graph();
        let items = graph_lane_items("pi ollama", &e, &r, ReaderConfig::default());
        let keys: Vec<&str> = items.iter().map(|i| i.key.as_str()).collect();
        assert!(keys.contains(&"item/a"));
        assert!(keys.contains(&"item/b"));
        assert!(keys.contains(&"item/c"));
        assert_eq!(keys.len(), 3, "no duplicates");

        let a = items.iter().find(|i| i.key == "item/a").unwrap();
        assert_eq!(a.entity_count, 2, "both Pi and Ollama reference item/a");
        assert_eq!(
            a.matched_entities,
            vec!["Ollama".to_string(), "Pi".to_string()]
        );

        let b = items.iter().find(|i| i.key == "item/b").unwrap();
        assert_eq!(b.entity_count, 1);
        assert_eq!(b.matched_entities, vec!["Pi".to_string()]);
    }

    #[test]
    fn higher_entity_count_ranks_first() {
        let (e, r) = graph();
        let items = graph_lane_items("pi ollama", &e, &r, ReaderConfig::default());
        assert_eq!(
            items[0].key, "item/a",
            "entity_count=2 ranks above entity_count=1"
        );
    }

    #[test]
    fn an_entity_with_no_items_contributes_nothing() {
        let mut b = GraphBuilder::new();
        // A description-bearing entity with an empty items list cannot occur
        // through GraphBuilder::add_item (every entity is added because an
        // item mentioned it), so this exercises the union logic directly:
        // an entity that matches but whose `.items` is empty must not
        // appear as, or contribute, any candidate key.
        b.add_item(
            "item/a",
            &[("Ghost".into(), "CONCEPT".into(), "haunts nothing".into())],
            &[],
        );
        let (mut e, r, _) = b.finish();
        e[0].items.clear();
        let items = graph_lane_items("ghost", &e, &r, ReaderConfig::default());
        assert!(
            items.is_empty(),
            "an entity with no items unions to nothing"
        );
    }

    #[test]
    fn deterministic_across_repeated_calls() {
        let (e, r) = graph();
        let a = graph_lane_items("pi ollama", &e, &r, ReaderConfig::default());
        let b = graph_lane_items("pi ollama", &e, &r, ReaderConfig::default());
        let ak: Vec<&str> = a.iter().map(|i| i.key.as_str()).collect();
        let bk: Vec<&str> = b.iter().map(|i| i.key.as_str()).collect();
        assert_eq!(ak, bk);
    }

    #[test]
    fn a_query_matching_nothing_unions_to_nothing() {
        let (e, r) = graph();
        let items = graph_lane_items("zzzznotinthegraph", &e, &r, ReaderConfig::default());
        assert!(items.is_empty());
    }

    fn test_item(key: &str, importance: f32, ts_offset_secs: i64) -> MemoryItem {
        use crate::types::{MemoryScope, Metadata};
        MemoryItem {
            key: key.to_string(),
            content: "content".to_string(),
            metadata: Metadata {
                topic: "t".to_string(),
                related_topics: vec![],
                tags: vec![],
                scope: MemoryScope::Topic("t".to_string()),
                timestamp: chrono::Utc::now() + chrono::Duration::seconds(ts_offset_secs),
                importance,
            },
        }
    }

    #[test]
    fn rank_retrieved_orders_by_entity_count_then_importance_then_recency() {
        let higher_count = GraphLaneRetrieved {
            item: test_item("low-importance-but-2-entities", 0.1, 0),
            matched_entities: vec!["A".into(), "B".into()],
            entity_count: 2,
        };
        let more_important = GraphLaneRetrieved {
            item: test_item("high-importance-1-entity", 0.9, 0),
            matched_entities: vec!["A".into()],
            entity_count: 1,
        };
        let more_recent = GraphLaneRetrieved {
            item: test_item("recent-1-entity", 0.1, 100),
            matched_entities: vec!["A".into()],
            entity_count: 1,
        };
        let ranked = rank_retrieved(vec![
            more_important.clone(),
            more_recent.clone(),
            higher_count.clone(),
        ]);
        assert_eq!(
            ranked[0].item.key, "low-importance-but-2-entities",
            "entity_count wins first"
        );
        assert_eq!(
            ranked[1].item.key, "high-importance-1-entity",
            "then importance"
        );
        assert_eq!(ranked[2].item.key, "recent-1-entity");
    }
}
