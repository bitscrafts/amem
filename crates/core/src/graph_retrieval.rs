//! spec-24: the graph must participate in RETRIEVAL, not only in injection.
//! spec-26: bounded multi-hop traversal over the same seeds.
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
//! whatever entities that already-tested function selected as SEEDS, so this
//! module adds no new matching logic and no new false-positive surface of
//! its own. The union can only ADD candidate items; it structurally cannot
//! perturb or remove anything from a caller's separate base retrieval.
//!
//! ## Multi-hop (spec-26)
//!
//! `graph_lane_items_with` bounds traversal beyond the seeds themselves:
//! hop 1 is exactly the seeds' own `.items` (never capped, so `hops == 1`
//! reproduces `graph_lane_items` byte-for-byte — see [`DEFAULT_HOPS`] and
//! [`LaneConfig`]). Hops 2 and 3 follow `relations`, treated as undirected,
//! bounded by [`LaneConfig::per_entity_fanout`], [`LaneConfig::frontier_cap`]
//! and [`LaneConfig::hub_item_limit`] so the traversal cannot explode across
//! a hub-heavy graph (see spec-26's Verified Premises for the measured
//! shape: two hops reach a p90 of 787 of 1187 corpus items). Every drop is
//! counted in [`LaneStats`], never silent.
//!
//! ## What this does not do
//!
//! Ranking by (seed_count, hop, entity_count, importance, recency) needs a
//! store lookup per candidate item (importance/timestamp live in
//! `Metadata`, not in `EntityRecord`), so this module stops at the pure,
//! store-free part: the traversal, deduplicated, with a provisional
//! deterministic order. The final rank + store-backed tie-break + cap to `k`
//! is `AgentMemory::graph_lane_retrieve[_with]`'s job (`memory.rs`), matching
//! the split `entity_reader::context_for_query` already keeps between "pure
//! ranking over records" and "the store-backed caller".

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::entity_graph::{EntityRecord, RelationRecord, normalise};
use crate::entity_reader::{self, ReaderConfig};
use crate::types::MemoryItem;

/// The served default hop count. `1` means "today's behaviour, byte for
/// byte" — multi-hop is opt-in until spec-26's R12 frozen rule promotes a
/// higher hop count after being measured (see `specs/26h-default-hops.py`).
/// Changed only by that measurement, never by taste.
pub const DEFAULT_HOPS: u8 = 1;

/// Tunables for [`graph_lane_items_with`], named rather than inlined so a
/// caller can see and vary them. Defaults are derived from the measured
/// shape of the graph (spec-26 Verified Premises), not from taste — see
/// that spec's Architecture section for the basis of each number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaneConfig {
    /// Number of hops to traverse. Must be `1..=3`; any other value is
    /// rejected by [`LaneConfigError::HopsOutOfRange`] rather than clamped.
    pub hops: u8,
    /// Maximum neighbours a single frontier entity follows per hop.
    pub per_entity_fanout: usize,
    /// Maximum entities kept in a hop's new frontier.
    pub frontier_cap: usize,
    /// Maximum hop->=2 candidate items kept in total, across all hops
    /// beyond the first.
    pub max_extra_candidates: usize,
    /// An entity reached at hop >= 2 whose `item_degree` exceeds this still
    /// bridges the next hop, but contributes no items of its own.
    pub hub_item_limit: usize,
}

impl Default for LaneConfig {
    fn default() -> Self {
        Self {
            hops: DEFAULT_HOPS,
            per_entity_fanout: 8,
            frontier_cap: 48,
            max_extra_candidates: 200,
            hub_item_limit: 25,
        }
    }
}

/// `hops` outside `1..=3` was requested. Never silently clamped: a clamp
/// would turn a caller's wrong request into a plausible-looking answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaneConfigError {
    HopsOutOfRange,
}

impl std::fmt::Display for LaneConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LaneConfigError::HopsOutOfRange => write!(f, "hops must be 1..=3"),
        }
    }
}

impl std::error::Error for LaneConfigError {}

/// Every drop the traversal makes, in the order the caps apply — never
/// silent (spec-26 R5). A capped result with all-zero counters is a defect:
/// it looks like a complete answer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct LaneStats {
    /// Number of seed entities `context_for_query` selected.
    pub seeds: usize,
    /// The `hops` value this run used.
    pub hops: u8,
    /// Entities newly reached at each hop, index 0 == hop 1 (the seeds).
    pub entities_per_hop: Vec<usize>,
    /// Neighbour edges not followed because of `per_entity_fanout`.
    pub fanout_capped: usize,
    /// Candidate entities dropped from a hop's new frontier by
    /// `frontier_cap`.
    pub frontier_capped: usize,
    /// Items not added because their entity was a hop->=2 hub
    /// (`item_degree > hub_item_limit`).
    pub hub_items_skipped: usize,
    /// Hop->=2 candidate items dropped by `max_extra_candidates`.
    pub candidates_capped: usize,
    /// Total candidate items in the final output.
    pub candidates_total: usize,
}

/// One graph-lane candidate, before the store-backed final rank.
///
/// `matched_entities` and `hop`/`seed_count`/`path` are the R3 "label"
/// requirement: a caller can see WHY this item was surfaced, not just that
/// it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphLaneItem {
    pub key: String,
    /// Names of the entities AT THE ITEM'S MINIMUM HOP whose `.items`
    /// contained this key, sorted for determinism.
    pub matched_entities: Vec<String>,
    /// `matched_entities.len()`, kept as a field so the ranking rule is
    /// visible without re-deriving it from the vector.
    pub entity_count: usize,
    /// The minimum hop at which this item was reached. `1` for a seed's own
    /// item, exactly as `graph_lane_items` always reported (implicitly).
    pub hop: u8,
    /// Number of distinct seed entities from which this item is reachable
    /// within `hops`, via ANY entity that holds it (not only the ones at
    /// the minimum hop). The "connects X to Y" signal: an item reached from
    /// two seeds through a shared neighbour has `seed_count == 2`.
    pub seed_count: usize,
    /// Entity display names from one seed to the entity whose `.items` held
    /// the key. Length 1 at hop 1, length 2 at hop 2, and so on. When
    /// several shortest paths exist, the lexicographically smallest
    /// sequence of NORMALISED names is chosen (the stored names are still
    /// display names).
    pub path: Vec<String>,
}

/// Walk the `.items` of the entities `entity_reader::context_for_query`
/// selects for `query`, and union them into candidate items — the `hops ==
/// 1` case of [`graph_lane_items_with`], kept as its own function so
/// existing callers (and this module's own contract: "one hop") do not need
/// to know [`DEFAULT_HOPS`], whatever that default becomes.
///
/// Pure function over the records: no store, no I/O. Does NOT cap to any
/// `k`: the caller ranks further with store-backed importance/recency
/// before capping.
pub fn graph_lane_items(
    query: &str,
    entities: &[EntityRecord],
    relations: &[RelationRecord],
    reader_cfg: ReaderConfig,
) -> Vec<GraphLaneItem> {
    graph_lane_items_with(
        query,
        entities,
        relations,
        reader_cfg,
        LaneConfig {
            hops: 1,
            ..LaneConfig::default()
        },
    )
    .expect("hops=1 is always in range")
    .0
}

/// Per-entity traversal state, keyed by normalised entity name.
struct NodeInfo {
    hop: u8,
    /// Normalised keys of every seed from which this entity is reachable
    /// within the traversal (via edges that survived the caps).
    seeds: BTreeSet<String>,
    /// The lexicographically-smallest (by normalised name) shortest path of
    /// DISPLAY names from a seed to this entity.
    path: Vec<String>,
}

/// Compare two candidate paths by their normalised-name sequence, keeping
/// whichever is lexicographically smaller (ties keep the first).
fn smaller_path(
    current: Option<(Vec<String>, Vec<String>)>,
    candidate_display: Vec<String>,
) -> Option<(Vec<String>, Vec<String>)> {
    let candidate_norm: Vec<String> = candidate_display.iter().map(|n| normalise(n)).collect();
    match &current {
        Some((norm, _)) if *norm <= candidate_norm => current,
        _ => Some((candidate_norm, candidate_display)),
    }
}

/// Hop-bounded traversal from the seeds `context_for_query` already selects
/// — spec-26. Seeds are exactly today's rule (R1); the traversal changes
/// only which items are ADDED after matching, never the matching itself.
///
/// Pure function over the records: no store, no I/O.
pub fn graph_lane_items_with(
    query: &str,
    entities: &[EntityRecord],
    relations: &[RelationRecord],
    reader_cfg: ReaderConfig,
    lane: LaneConfig,
) -> Result<(Vec<GraphLaneItem>, LaneStats), LaneConfigError> {
    if !(1..=3).contains(&lane.hops) {
        return Err(LaneConfigError::HopsOutOfRange);
    }

    let ctx = entity_reader::context_for_query(query, entities, relations, reader_cfg);

    let by_key: BTreeMap<String, &EntityRecord> =
        entities.iter().map(|e| (normalise(&e.name), e)).collect();

    // Undirected adjacency: neighbour key -> summed evidence-item count
    // across every relation (in either direction, every description)
    // connecting the pair. `strength` is never read here (R6): it is
    // saturated (75.6% sit at 0.8-0.9) and carries almost no signal.
    let mut adj: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
    for r in relations {
        if !by_key.contains_key(&r.source) || !by_key.contains_key(&r.target) {
            continue;
        }
        let evidence = r.items.len();
        *adj.entry(r.source.clone())
            .or_default()
            .entry(r.target.clone())
            .or_default() += evidence;
        *adj.entry(r.target.clone())
            .or_default()
            .entry(r.source.clone())
            .or_default() += evidence;
    }

    let mut stats = LaneStats {
        seeds: ctx.entities.len(),
        hops: lane.hops,
        ..LaneStats::default()
    };

    let mut nodes: BTreeMap<String, NodeInfo> = BTreeMap::new();
    for c in &ctx.entities {
        let key = normalise(&c.entity.name);
        nodes.entry(key.clone()).or_insert_with(|| NodeInfo {
            hop: 1,
            seeds: BTreeSet::from([key]),
            path: vec![c.entity.name.clone()],
        });
    }
    stats.entities_per_hop.push(nodes.len());

    let mut current_frontier: Vec<String> = nodes.keys().cloned().collect();

    for h in 2..=lane.hops {
        if current_frontier.is_empty() {
            stats.entities_per_hop.push(0);
            continue;
        }

        // Per-entity fan-out: each frontier entity follows at most
        // `per_entity_fanout` unvisited neighbours, chosen by (evidence
        // desc, neighbour item_degree asc, neighbour key asc).
        let mut candidate_edges: BTreeMap<String, Vec<(String, usize)>> = BTreeMap::new();
        for x in &current_frontier {
            let Some(neighbours) = adj.get(x) else {
                continue;
            };
            let mut unvisited: Vec<(String, usize)> = neighbours
                .iter()
                .filter(|(y, _)| !nodes.contains_key(*y))
                .map(|(y, e)| (y.clone(), *e))
                .collect();
            unvisited.sort_by(|(ya, ea), (yb, eb)| {
                eb.cmp(ea)
                    .then_with(|| {
                        let da = by_key.get(ya).map(|e| e.item_degree).unwrap_or(u32::MAX);
                        let db = by_key.get(yb).map(|e| e.item_degree).unwrap_or(u32::MAX);
                        da.cmp(&db)
                    })
                    .then_with(|| ya.cmp(yb))
            });
            let followed = unvisited.len().min(lane.per_entity_fanout);
            stats.fanout_capped += unvisited.len() - followed;
            for (y, evidence) in unvisited.into_iter().take(followed) {
                candidate_edges
                    .entry(y)
                    .or_default()
                    .push((x.clone(), evidence));
            }
        }

        // Frontier size: rank the union of followed neighbours the same
        // way, then keep at most `frontier_cap`.
        let mut ranked: Vec<(String, usize)> = candidate_edges
            .iter()
            .map(|(y, edges)| (y.clone(), edges.iter().map(|(_, e)| *e).sum::<usize>()))
            .collect();
        ranked.sort_by(|(ya, sa), (yb, sb)| {
            sb.cmp(sa)
                .then_with(|| {
                    let da = by_key.get(ya).map(|e| e.item_degree).unwrap_or(u32::MAX);
                    let db = by_key.get(yb).map(|e| e.item_degree).unwrap_or(u32::MAX);
                    da.cmp(&db)
                })
                .then_with(|| ya.cmp(yb))
        });
        let keep = ranked.len().min(lane.frontier_cap);
        stats.frontier_capped += ranked.len() - keep;

        let mut new_frontier: Vec<String> = Vec::with_capacity(keep);
        for (y, _score) in ranked.into_iter().take(keep) {
            let Some(y_entity) = by_key.get(&y) else {
                continue;
            };
            let edges = &candidate_edges[&y];
            let mut seeds: BTreeSet<String> = BTreeSet::new();
            let mut best: Option<(Vec<String>, Vec<String>)> = None;
            for (x, _e) in edges {
                let Some(xinfo) = nodes.get(x) else { continue };
                seeds.extend(xinfo.seeds.iter().cloned());
                let mut candidate_path = xinfo.path.clone();
                candidate_path.push(y_entity.name.clone());
                best = smaller_path(best, candidate_path);
            }
            let Some((_, path)) = best else { continue };
            nodes.insert(
                y.clone(),
                NodeInfo {
                    hop: h,
                    seeds,
                    path,
                },
            );
            new_frontier.push(y);
        }
        stats.entities_per_hop.push(new_frontier.len());
        current_frontier = new_frontier;
    }

    // Hub items: an entity reached at hop >= 2 whose item_degree exceeds
    // `hub_item_limit` still bridged the next hop above, but contributes no
    // items here.
    struct ItemEntry {
        hop: u8,
        seeds: BTreeSet<String>,
        entity_key: String,
    }
    let mut item_entries: BTreeMap<String, Vec<ItemEntry>> = BTreeMap::new();
    for (ekey, info) in &nodes {
        let Some(entity) = by_key.get(ekey) else {
            continue;
        };
        if info.hop >= 2 && entity.item_degree as usize > lane.hub_item_limit {
            stats.hub_items_skipped += entity.items.len();
            continue;
        }
        for item_key in &entity.items {
            item_entries
                .entry(item_key.clone())
                .or_default()
                .push(ItemEntry {
                    hop: info.hop,
                    seeds: info.seeds.clone(),
                    entity_key: ekey.clone(),
                });
        }
    }

    let mut hop1_items: Vec<GraphLaneItem> = Vec::new();
    let mut extra_items: Vec<GraphLaneItem> = Vec::new();

    for (key, entries) in &item_entries {
        let min_hop = entries.iter().map(|e| e.hop).min().unwrap_or(1);

        let mut matched_entities: Vec<String> = entries
            .iter()
            .filter(|e| e.hop == min_hop)
            .filter_map(|e| by_key.get(&e.entity_key).map(|ent| ent.name.clone()))
            .collect();
        matched_entities.sort();
        matched_entities.dedup();
        let entity_count = matched_entities.len();

        let mut seeds: BTreeSet<String> = BTreeSet::new();
        for e in entries {
            seeds.extend(e.seeds.iter().cloned());
        }
        let seed_count = seeds.len();

        let mut best: Option<(Vec<String>, Vec<String>)> = None;
        for e in entries.iter().filter(|e| e.hop == min_hop) {
            if let Some(info) = nodes.get(&e.entity_key) {
                best = smaller_path(best, info.path.clone());
            }
        }
        let path = best.map(|(_, p)| p).unwrap_or_default();

        let item = GraphLaneItem {
            key: key.clone(),
            matched_entities,
            entity_count,
            hop: min_hop,
            seed_count,
            path,
        };
        if min_hop == 1 {
            hop1_items.push(item);
        } else {
            extra_items.push(item);
        }
    }

    let rank_key = |a: &GraphLaneItem, b: &GraphLaneItem| {
        b.seed_count
            .cmp(&a.seed_count)
            .then_with(|| a.hop.cmp(&b.hop))
            .then_with(|| b.entity_count.cmp(&a.entity_count))
            .then_with(|| a.key.cmp(&b.key))
    };

    // Extra candidates (hop >= 2): capped at `max_extra_candidates`, in
    // ranking order. Hop-1 candidates are never capped (R5, preserves R2).
    extra_items.sort_by(rank_key);
    let keep_extra = extra_items.len().min(lane.max_extra_candidates);
    stats.candidates_capped = extra_items.len() - keep_extra;
    extra_items.truncate(keep_extra);

    let mut out: Vec<GraphLaneItem> = hop1_items;
    out.extend(extra_items);
    out.sort_by(rank_key);
    stats.candidates_total = out.len();

    Ok((out, stats))
}

/// A graph-lane candidate that survived the store lookup (the item still
/// exists — see `AgentMemory::graph_lane_retrieve`'s fail-open contract for
/// archived/evicted keys), with its final store-backed rank inputs attached.
#[derive(Debug, Clone)]
pub struct GraphLaneRetrieved {
    pub item: MemoryItem,
    pub matched_entities: Vec<String>,
    pub entity_count: usize,
    pub hop: u8,
    pub seed_count: usize,
    pub path: Vec<String>,
}

/// The final rank: more distinct seeds first (the "connects X to Y"
/// signal), then a smaller hop, then more matched entities at that hop,
/// then higher importance, then more recent, then key for determinism —
/// spec-26 R4. At `hops = 1`, `seed_count == entity_count` and every
/// `hop == 1`, so this reduces to spec-24's original order.
pub fn rank_retrieved(mut items: Vec<GraphLaneRetrieved>) -> Vec<GraphLaneRetrieved> {
    items.sort_by(|a, b| {
        b.seed_count
            .cmp(&a.seed_count)
            .then_with(|| a.hop.cmp(&b.hop))
            .then_with(|| b.entity_count.cmp(&a.entity_count))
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
            hop: 1,
            seed_count: 2,
            path: vec!["A".into()],
        };
        let more_important = GraphLaneRetrieved {
            item: test_item("high-importance-1-entity", 0.9, 0),
            matched_entities: vec!["A".into()],
            entity_count: 1,
            hop: 1,
            seed_count: 1,
            path: vec!["A".into()],
        };
        let more_recent = GraphLaneRetrieved {
            item: test_item("recent-1-entity", 0.1, 100),
            matched_entities: vec!["A".into()],
            entity_count: 1,
            hop: 1,
            seed_count: 1,
            path: vec!["A".into()],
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

    // ------------------------------------------------------------------
    // spec-26: multi-hop traversal
    // ------------------------------------------------------------------

    /// A verbatim copy of `graph_lane_items`'s body BEFORE spec-26 (the one
    /// hop union), pasted here so R2 compares `graph_lane_items_with(hops=1)`
    /// against an independent implementation rather than against itself —
    /// comparing `graph_lane_items` to `graph_lane_items_with` once the
    /// former delegates to the latter would be tautological.
    fn one_hop_reference(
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
    fn bridge_graph() -> (Vec<EntityRecord>, Vec<RelationRecord>) {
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

    #[test]
    fn multihop_hop2_reaches_a_bridge_item_hop1_cannot() {
        let (e, r) = bridge_graph();

        let (items1, _) = graph_lane_items_with(
            "xray yankee",
            &e,
            &r,
            ReaderConfig::default(),
            LaneConfig {
                hops: 1,
                ..LaneConfig::default()
            },
        )
        .unwrap();
        assert!(
            !items1.iter().any(|i| i.key == "item/n"),
            "hop1 must not reach the bridge item"
        );

        let (items2, _) = graph_lane_items_with(
            "xray yankee",
            &e,
            &r,
            ReaderConfig::default(),
            LaneConfig {
                hops: 2,
                ..LaneConfig::default()
            },
        )
        .unwrap();
        let n = items2
            .iter()
            .find(|i| i.key == "item/n")
            .expect("hop2 must reach the bridge item");
        assert_eq!(n.hop, 2);
        assert_eq!(n.seed_count, 2, "reachable from both X and Y");
        assert!(
            n.path == vec!["Xray".to_string(), "Nexus".to_string()]
                || n.path == vec!["Yankee".to_string(), "Nexus".to_string()],
            "path must be the lexicographically smallest of the two shortest paths, got {:?}",
            n.path
        );
    }

    #[test]
    fn multihop_hop2_does_not_reach_an_unconnected_item() {
        let (e, r) = bridge_graph();
        for hops in 1..=3u8 {
            let (items, _) = graph_lane_items_with(
                "xray yankee",
                &e,
                &r,
                ReaderConfig::default(),
                LaneConfig {
                    hops,
                    ..LaneConfig::default()
                },
            )
            .unwrap();
            assert!(
                !items.iter().any(|i| i.key == "item/z"),
                "item/z is unconnected to X/N/Y and must never appear (hops={hops})"
            );
        }
    }

    #[test]
    fn multihop_hops_out_of_range_is_rejected() {
        let (e, r) = graph();
        for bad in [0u8, 4u8] {
            let err = graph_lane_items_with(
                "pi",
                &e,
                &r,
                ReaderConfig::default(),
                LaneConfig {
                    hops: bad,
                    ..LaneConfig::default()
                },
            )
            .unwrap_err();
            assert_eq!(err, LaneConfigError::HopsOutOfRange);
        }
    }

    /// R2 is the acceptance test: `graph_lane_items_with(hops=1)` must match
    /// an independent one-hop implementation exactly, on a graph where hop 2
    /// would add something if the hop boundary were off by one.
    #[test]
    fn multihop_hops1_is_identical_to_the_one_hop_lane() {
        let (e, r) = bridge_graph();
        for query in ["xray yankee", "xray", "yankee", "nexus"] {
            let (via_with, _) = graph_lane_items_with(
                query,
                &e,
                &r,
                ReaderConfig::default(),
                LaneConfig {
                    hops: 1,
                    ..LaneConfig::default()
                },
            )
            .unwrap();
            let reference = one_hop_reference(query, &e, &r, ReaderConfig::default());

            let via_with_keys: Vec<&str> = via_with.iter().map(|i| i.key.as_str()).collect();
            let reference_keys: Vec<&str> = reference.iter().map(|(k, ..)| k.as_str()).collect();
            assert_eq!(via_with_keys, reference_keys, "query={query:?}");

            for (got, (_, want_matched, want_count)) in via_with.iter().zip(reference.iter()) {
                assert_eq!(&got.matched_entities, want_matched, "query={query:?}");
                assert_eq!(&got.entity_count, want_count, "query={query:?}");
                assert_eq!(got.hop, 1, "query={query:?}");
            }
        }
    }

    #[test]
    fn multihop_empty_seed_set_returns_nothing_at_every_hop() {
        let (e, r) = bridge_graph();
        for hops in 1..=3u8 {
            let (items, stats) = graph_lane_items_with(
                "zzzznotinthegraph",
                &e,
                &r,
                ReaderConfig::default(),
                LaneConfig {
                    hops,
                    ..LaneConfig::default()
                },
            )
            .unwrap();
            assert!(items.is_empty(), "hops={hops}");
            assert_eq!(stats.seeds, 0, "hops={hops}");
            assert_eq!(stats.fanout_capped, 0, "hops={hops}");
            assert_eq!(stats.frontier_capped, 0, "hops={hops}");
            assert_eq!(stats.hub_items_skipped, 0, "hops={hops}");
            assert_eq!(stats.candidates_capped, 0, "hops={hops}");
            assert_eq!(stats.candidates_total, 0, "hops={hops}");
            assert!(
                stats.entities_per_hop.iter().all(|&n| n == 0),
                "hops={hops} entities_per_hop={:?}",
                stats.entities_per_hop
            );
        }
    }

    #[test]
    fn multihop_label_is_minimum_hop() {
        // item/a is held by seed X AND by X's neighbour N (a second mention
        // of the same item), so at hops=2 item/a must still label as hop 1,
        // matched only by X.
        let mut b = GraphBuilder::new();
        b.add_item(
            "item/a",
            &[
                ("Xray".into(), "CONCEPT".into(), "x concept".into()),
                ("Nexus".into(), "CONCEPT".into(), "n concept".into()),
            ],
            &[("Xray".into(), "Nexus".into(), "x relates to n".into(), 0.8)],
        );
        let (e, r, _) = b.finish();
        let (items, _) = graph_lane_items_with(
            "xray",
            &e,
            &r,
            ReaderConfig::default(),
            LaneConfig {
                hops: 2,
                ..LaneConfig::default()
            },
        )
        .unwrap();
        let a = items.iter().find(|i| i.key == "item/a").unwrap();
        assert_eq!(a.hop, 1);
        assert_eq!(a.matched_entities, vec!["Xray".to_string()]);
    }

    #[test]
    fn multihop_bridge_outranks_single_seed_hop2_item() {
        // Two seeds X, Y, both connected to bridge N (item/n, seed_count=2).
        // X is also connected to a private neighbour P (item/p,
        // seed_count=1). Both are hop-2 items; the bridge must rank first.
        let mut b = GraphBuilder::new();
        b.add_item(
            "item/x",
            &[("Xray".into(), "CONCEPT".into(), "xray".into())],
            &[],
        );
        b.add_item(
            "item/y",
            &[("Yankee".into(), "CONCEPT".into(), "yankee".into())],
            &[],
        );
        b.add_item(
            "item/n",
            &[("Nexus".into(), "CONCEPT".into(), "bridge".into())],
            &[
                ("Xray".into(), "Nexus".into(), "x to n".into(), 0.8),
                ("Nexus".into(), "Yankee".into(), "n to y".into(), 0.8),
            ],
        );
        b.add_item(
            "item/p",
            &[("Papa".into(), "CONCEPT".into(), "private neighbour".into())],
            &[("Xray".into(), "Papa".into(), "x to p".into(), 0.8)],
        );
        let (e, r, _) = b.finish();
        let (items, _) = graph_lane_items_with(
            "xray yankee",
            &e,
            &r,
            ReaderConfig::default(),
            LaneConfig {
                hops: 2,
                ..LaneConfig::default()
            },
        )
        .unwrap();
        let n_pos = items.iter().position(|i| i.key == "item/n").unwrap();
        let p_pos = items.iter().position(|i| i.key == "item/p").unwrap();
        assert!(
            n_pos < p_pos,
            "the 2-seed bridge item must outrank the 1-seed item: {items:#?}"
        );
    }

    #[test]
    fn multihop_fanout_cap_drops_and_counts() {
        let mut b = GraphBuilder::new();
        b.add_item(
            "item/s",
            &[("Sierra".into(), "CONCEPT".into(), "sierra".into())],
            &[],
        );
        let mut relations: Vec<(String, String, String, f64)> = Vec::new();
        for i in 0..20 {
            let name = format!("N{i:02}");
            b.add_item(
                &format!("item/n{i:02}"),
                &[(name.clone(), "CONCEPT".into(), format!("neighbour {i}"))],
                &[],
            );
            relations.push(("Sierra".into(), name, "s relates".into(), 0.5));
        }
        b.add_item(
            "item/s-rel",
            &[("Sierra".into(), "CONCEPT".into(), "sierra".into())],
            &relations,
        );
        let (e, r, _) = b.finish();
        let (items, stats) = graph_lane_items_with(
            "sierra",
            &e,
            &r,
            ReaderConfig::default(),
            LaneConfig {
                hops: 2,
                per_entity_fanout: 8,
                ..LaneConfig::default()
            },
        )
        .unwrap();
        assert_eq!(stats.fanout_capped, 12, "20 neighbours - 8 followed = 12");
        // Every hop-2 item comes from exactly one followed neighbour here.
        let hop2_count = items.iter().filter(|i| i.hop == 2).count();
        assert_eq!(hop2_count, 8, "exactly 8 neighbours followed");
    }

    #[test]
    fn multihop_candidate_cap_drops_and_counts() {
        let mut b = GraphBuilder::new();
        b.add_item(
            "item/s",
            &[("Sierra".into(), "CONCEPT".into(), "sierra".into())],
            &[],
        );
        let mut relations: Vec<(String, String, String, f64)> = Vec::new();
        for i in 0..7 {
            let name = format!("N{i:02}");
            b.add_item(
                &format!("item/n{i:02}"),
                &[(name.clone(), "CONCEPT".into(), format!("neighbour {i}"))],
                &[],
            );
            relations.push(("Sierra".into(), name, "s relates".into(), 0.5));
        }
        b.add_item(
            "item/s-rel",
            &[("Sierra".into(), "CONCEPT".into(), "sierra".into())],
            &relations,
        );
        let (e, r, _) = b.finish();
        let (items, stats) = graph_lane_items_with(
            "sierra",
            &e,
            &r,
            ReaderConfig::default(),
            LaneConfig {
                hops: 2,
                max_extra_candidates: 5,
                ..LaneConfig::default()
            },
        )
        .unwrap();
        let hop2_count = items.iter().filter(|i| i.hop == 2).count();
        assert_eq!(hop2_count, 5, "capped to max_extra_candidates");
        assert_eq!(stats.candidates_capped, 2, "7 candidates - 5 kept = 2");
        let hop1_count = items.iter().filter(|i| i.hop == 1).count();
        assert_eq!(
            hop1_count, 2,
            "item/s and item/s-rel: hop-1 candidates are never capped"
        );
    }

    #[test]
    fn multihop_hub_contributes_no_items_but_bridges() {
        // S -- HUB -- FAR. HUB has item_degree=30 (> hub_item_limit=25), so
        // its own items are skipped, but it still bridges to FAR at hop 3.
        let mut b = GraphBuilder::new();
        b.add_item(
            "item/s",
            &[("Sierra".into(), "CONCEPT".into(), "sierra".into())],
            &[],
        );
        let mut hub_items: Vec<String> = Vec::new();
        for i in 0..30 {
            let key = format!("item/hub{i:02}");
            b.add_item(&key, &[("HUB".into(), "CONCEPT".into(), "hub".into())], &[]);
            hub_items.push(key);
        }
        b.add_item(
            "item/s-hub",
            &[
                ("Sierra".into(), "CONCEPT".into(), "sierra".into()),
                ("HUB".into(), "CONCEPT".into(), "hub".into()),
            ],
            &[("Sierra".into(), "HUB".into(), "s to hub".into(), 0.8)],
        );
        b.add_item(
            "item/far",
            &[
                ("HUB".into(), "CONCEPT".into(), "hub".into()),
                ("FAR".into(), "CONCEPT".into(), "far".into()),
            ],
            &[("HUB".into(), "FAR".into(), "hub to far".into(), 0.8)],
        );
        let (e, r, _) = b.finish();

        let (items3, stats3) = graph_lane_items_with(
            "sierra",
            &e,
            &r,
            ReaderConfig::default(),
            LaneConfig {
                hops: 3,
                hub_item_limit: 25,
                ..LaneConfig::default()
            },
        )
        .unwrap();
        assert!(
            !items3.iter().any(|i| hub_items.contains(&i.key)),
            "hub items must be absent"
        );
        assert!(
            stats3.hub_items_skipped >= 30,
            "hub_items_skipped={}",
            stats3.hub_items_skipped
        );
        let far = items3
            .iter()
            .find(|i| i.key == "item/far")
            .expect("hop-3 entity's items present despite the hop-2 hub");
        assert_eq!(far.hop, 3);
    }

    #[test]
    fn multihop_strength_does_not_affect_selection() {
        let mut b1 = GraphBuilder::new();
        b1.add_item(
            "item/s",
            &[("Sierra".into(), "CONCEPT".into(), "sierra".into())],
            &[],
        );
        b1.add_item(
            "item/a",
            &[("Alfa".into(), "CONCEPT".into(), "a".into())],
            &[],
        );
        b1.add_item(
            "item/b",
            &[("Bravo".into(), "CONCEPT".into(), "b".into())],
            &[],
        );
        b1.add_item(
            "item/s-rel",
            &[("Sierra".into(), "CONCEPT".into(), "sierra".into())],
            &[
                ("Sierra".into(), "Alfa".into(), "s to a".into(), 0.1),
                ("Sierra".into(), "Bravo".into(), "s to b".into(), 0.9),
            ],
        );
        let (e1, r1, _) = b1.finish();

        let mut b2 = GraphBuilder::new();
        b2.add_item(
            "item/s",
            &[("Sierra".into(), "CONCEPT".into(), "sierra".into())],
            &[],
        );
        b2.add_item(
            "item/a",
            &[("Alfa".into(), "CONCEPT".into(), "a".into())],
            &[],
        );
        b2.add_item(
            "item/b",
            &[("Bravo".into(), "CONCEPT".into(), "b".into())],
            &[],
        );
        b2.add_item(
            "item/s-rel",
            &[("Sierra".into(), "CONCEPT".into(), "sierra".into())],
            &[
                ("Sierra".into(), "Alfa".into(), "s to a".into(), 0.9),
                ("Sierra".into(), "Bravo".into(), "s to b".into(), 0.1),
            ],
        );
        let (e2, r2, _) = b2.finish();

        let lane = LaneConfig {
            hops: 2,
            per_entity_fanout: 1,
            ..LaneConfig::default()
        };
        let (items1, stats1) =
            graph_lane_items_with("sierra", &e1, &r1, ReaderConfig::default(), lane).unwrap();
        let (items2, stats2) =
            graph_lane_items_with("sierra", &e2, &r2, ReaderConfig::default(), lane).unwrap();
        assert_eq!(items1, items2, "swapping strength must not change output");
        assert_eq!(stats1, stats2);
    }

    #[test]
    fn multihop_deterministic_under_input_permutation() {
        let (e, r) = bridge_graph();
        let mut e_rev = e.clone();
        e_rev.reverse();
        let mut r_rev = r.clone();
        r_rev.reverse();

        for hops in 1..=3u8 {
            let lane = LaneConfig {
                hops,
                ..LaneConfig::default()
            };
            let (a, sa) =
                graph_lane_items_with("xray yankee", &e, &r, ReaderConfig::default(), lane)
                    .unwrap();
            let (b, sb) =
                graph_lane_items_with("xray yankee", &e_rev, &r_rev, ReaderConfig::default(), lane)
                    .unwrap();
            assert_eq!(a, b, "hops={hops}");
            assert_eq!(sa, sb, "hops={hops}");
        }
    }
}
