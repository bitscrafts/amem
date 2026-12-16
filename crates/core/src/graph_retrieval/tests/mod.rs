use super::*;

use crate::entity_graph::GraphBuilder;

/// Two entities: "Pi" (mentioned in item/a and item/b), "Ollama"
/// (mentioned in item/a and item/c). Querying "pi ollama" must union to
/// {a, b, c}, with item/a's entity_count == 2 (both entities reference
/// it) and item/b, item/c at entity_count == 1.
pub(super) fn graph() -> (Vec<EntityRecord>, Vec<RelationRecord>) {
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

pub(super) fn test_item(key: &str, importance: f32, ts_offset_secs: i64) -> MemoryItem {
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

// ------------------------------------------------------------------
// spec-26: multi-hop traversal
// ------------------------------------------------------------------

/// A verbatim copy of `graph_lane_items`'s body BEFORE spec-26 (the one
/// hop union), pasted here so R2 compares `graph_lane_items_with(hops=1)`
/// against an independent implementation rather than against itself —
/// comparing `graph_lane_items` to `graph_lane_items_with` once the
/// former delegates to the latter would be tautological.
pub(super) fn one_hop_reference(
    query: &str,
    entities: &[EntityRecord],
    relations: &[RelationRecord],
    reader_cfg: ReaderConfig,
) -> Vec<(String, Vec<String>, usize)> {
    use std::collections::HashMap;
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

    let mut out: Vec<(String, Vec<String>, usize)> = by_key
        .into_iter()
        .map(|(key, mut matched_entities)| {
            matched_entities.sort();
            matched_entities.dedup();
            let entity_count = matched_entities.len();
            (key, matched_entities, entity_count)
        })
        .collect();

    out.sort_by(|a, b| a.2.cmp(&b.2).reverse().then_with(|| a.0.cmp(&b.0)));
    out
}

/// Fixture for hop2/hop3 tests: X -- N -- Y, plus an isolated Z with its
/// own item (R1-CONTROL).
pub(super) fn bridge_graph() -> (Vec<EntityRecord>, Vec<RelationRecord>) {
    let mut b = GraphBuilder::new();
    b.add_item(
        "item/x",
        &[("Xray".into(), "CONCEPT".into(), "x concept".into())],
        &[],
    );
    b.add_item(
        "item/y",
        &[("Yankee".into(), "CONCEPT".into(), "y concept".into())],
        &[],
    );
    b.add_item(
        "item/n",
        &[("Nexus".into(), "CONCEPT".into(), "n bridges x and y".into())],
        &[
            ("Xray".into(), "Nexus".into(), "x relates to n".into(), 0.8),
            (
                "Nexus".into(),
                "Yankee".into(),
                "n relates to y".into(),
                0.8,
            ),
        ],
    );
    b.add_item(
        "item/z",
        &[(
            "Zulu".into(),
            "CONCEPT".into(),
            "z concept unrelated".into(),
        )],
        &[],
    );
    let (e, r, _) = b.finish();
    (e, r)
}

// ------------------------------------------------------------------
// spec-27: relations as retrieval targets
// ------------------------------------------------------------------

/// A and B, each with its own item, plus item/r which adds ONLY the
/// relation A -> B (so no entity reaches item/r).
pub(super) fn rel_graph() -> (Vec<EntityRecord>, Vec<RelationRecord>) {
    let mut b = GraphBuilder::new();
    b.add_item(
        "item/a",
        &[("Alpha".into(), "CONCEPT".into(), "alpha service".into())],
        &[],
    );
    b.add_item(
        "item/b",
        &[("Beta".into(), "CONCEPT".into(), "beta service".into())],
        &[],
    );
    b.add_item(
        "item/r",
        &[],
        &[(
            "Alpha".into(),
            "Beta".into(),
            "deploy rollback broke the cron schedule".into(),
            0.8,
        )],
    );
    let (e, r, _) = b.finish();
    (e, r)
}

/// One relation is far below the default 2% document-frequency cap, so
/// small fixtures lift the cap and keep every other default.
pub(super) fn rel_lane(relation_targets: bool) -> LaneConfig {
    LaneConfig {
        relation_targets,
        relation_max_term_df_share: 1.0,
        ..LaneConfig::default()
    }
}

/// Entities Pi/Ollama with items a, b, c (as in `graph()`) plus relations
/// that a query can reach by text: one citing item/r only, one citing
/// item/a (already an entity candidate).
pub(super) fn relation_rich_graph() -> (Vec<EntityRecord>, Vec<RelationRecord>) {
    let mut b = GraphBuilder::new();
    b.add_item(
        "item/a",
        &[
            ("Pi".into(), "TOOL".into(), "An agent CLI tool".into()),
            ("Ollama".into(), "TOOL".into(), "An LLM provider".into()),
        ],
        &[(
            "Pi".into(),
            "Ollama".into(),
            "pi calls ollama for completions".into(),
            0.9,
        )],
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
    b.add_item(
        "item/r",
        &[],
        &[(
            "Pi".into(),
            "Ollama".into(),
            "rollback of the provider broke the cron run".into(),
            0.8,
        )],
    );
    let (e, r, _) = b.finish();
    (e, r)
}
mod part1;
mod part2;
mod part3;
