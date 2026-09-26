//! Entity-graph I/O: types + the cache reader. The store-facing half lives in
//! `store::redb_store` because `RedbStore`'s database handle is private and
//! reaching into it from another module would mean widening that field's
//! visibility — a change with no benefit outside this feature.
//!
//! Compiled only with the `entity-graph` feature, so the default build and
//! `--all-targets` linting are unaffected.
//!
//! The graph is a DERIVED VIEW: this module never writes to `ITEMS`.

use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::entity_graph::{EntityRecord, GraphBuilder, GraphStats, RelationRecord};

/// One line of the extraction cache, as written by the extractor example.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CacheRecord {
    pub key: String,
    #[serde(default)]
    pub entities: Vec<CacheEntity>,
    #[serde(default)]
    pub relationships: Vec<CacheRelation>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CacheEntity {
    pub name: String,
    #[serde(rename = "type", default)]
    pub entity_type: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CacheRelation {
    pub source: String,
    pub target: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub strength: f64,
}

/// What reading a cache produced.
#[derive(Debug, Default)]
pub struct BuiltGraph {
    pub entities: Vec<EntityRecord>,
    pub relations: Vec<RelationRecord>,
    pub stats: GraphStats,
    /// Cache lines whose `error` field was set — skipped, never silent.
    pub failed_records: usize,
    /// Cache lines that could not be parsed at all (corrupt or half-written).
    pub unparseable_lines: usize,
}

/// Read the cache into a finalised graph.
///
/// A failed record is skipped and COUNTED rather than aborting the rebuild: a
/// partial corpus must still produce a usable partial graph, and "how much is
/// missing" has to be visible rather than inferred.
pub fn build_from_cache(cache: &Path) -> std::io::Result<BuiltGraph> {
    let f = std::fs::File::open(cache)?;
    let mut b = GraphBuilder::new();
    let mut failed_records = 0usize;
    let mut unparseable_lines = 0usize;
    for line in BufReader::new(f).lines().map_while(Result::ok) {
        if line.trim().is_empty() {
            continue;
        }
        let rec: CacheRecord = match serde_json::from_str(&line) {
            Ok(r) => r,
            Err(_) => {
                unparseable_lines += 1;
                continue;
            }
        };
        if rec.error.is_some() {
            failed_records += 1;
            continue;
        }
        let ents: Vec<(String, String, String)> = rec
            .entities
            .iter()
            .map(|e| (e.name.clone(), e.entity_type.clone(), e.description.clone()))
            .collect();
        let rels: Vec<(String, String, String, f64)> = rec
            .relationships
            .iter()
            .map(|r| {
                (
                    r.source.clone(),
                    r.target.clone(),
                    r.description.clone(),
                    r.strength,
                )
            })
            .collect();
        b.add_item(&rec.key, &ents, &rels);
    }
    let (entities, relations, stats) = b.finish();
    Ok(BuiltGraph {
        entities,
        relations,
        stats,
        failed_records,
        unparseable_lines,
    })
}

/// Result of an expansion: entities reachable from a hit set, and the relations
/// among them.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Expansion {
    pub entities: Vec<EntityRecord>,
    pub relations: Vec<RelationRecord>,
    /// Item keys that produced the seed hit set (provenance for citation).
    pub seed_items: Vec<String>,
    /// Entities dropped because they carried no description — reported, not
    /// silent: a hop that adds no knowledge is not worth taking.
    pub undescribed_skipped: usize,
}

/// Counts read back from the store — a rebuild that did not land must be
/// detectable, so every write is followed by a read.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GraphCounts {
    pub entities: usize,
    pub relations: usize,
}

/// `amem entity-graph status` (spec-12 R5): counts PLUS corpus coverage, all
/// read back from the store rather than a cache file. A status that reports
/// entity counts while hiding how much of the corpus is missing is the
/// "counter that cannot see the defect" trap this type exists to avoid.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct EntityGraphStatus {
    pub entities: usize,
    pub relations: usize,
    /// Entities with `relation_degree == 0` — connected to no other entity.
    pub isolated_entities: usize,
    /// Distinct item keys carrying at least one entity.
    pub items_with_entity: usize,
    /// Total item keys live in `ITEMS`.
    pub items_total: usize,
}

impl EntityGraphStatus {
    /// `covered/items (pct)`, `0.0` when there are no items at all rather
    /// than a division-by-zero panic or a NaN slipping into a report.
    pub fn coverage_pct(&self) -> f64 {
        if self.items_total == 0 {
            0.0
        } else {
            100.0 * self.items_with_entity as f64 / self.items_total as f64
        }
    }
}

/// Deduplicate a key list, preserving order.
pub fn dedup_keys(keys: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    keys.iter()
        .filter(|k| seen.insert((*k).clone()))
        .cloned()
        .collect()
}

/// The entity tables' names, so tests and docs assert them in one place rather
/// than by string literal at each call site.
pub fn table_names() -> [&'static str; 4] {
    ["entity", "relation", "entity_by_item", "relation_by_entity"]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_pct_is_zero_with_no_items_rather_than_a_division_by_zero() {
        let s = EntityGraphStatus::default();
        assert_eq!(s.coverage_pct(), 0.0);
    }

    #[test]
    fn coverage_pct_is_the_covered_fraction() {
        let s = EntityGraphStatus {
            items_with_entity: 3,
            items_total: 4,
            ..Default::default()
        };
        assert!((s.coverage_pct() - 75.0).abs() < 1e-9);
    }
}
