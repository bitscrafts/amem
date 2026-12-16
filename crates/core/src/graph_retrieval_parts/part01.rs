use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::entity_graph::{EntityRecord, RelationRecord, graph_key, normalise};
use crate::entity_reader::{self, ReaderConfig};
use crate::types::MemoryItem;

/// The served default hop count. `1` means "today's behaviour, byte for
/// byte" — multi-hop is opt-in until spec-26's R12 frozen rule promotes a
/// higher hop count after being measured (see `specs/26h-default-hops.py`).
/// Changed only by that measurement, never by taste.
pub const DEFAULT_HOPS: u8 = 1;

/// Whether the served lane also matches RELATIONS by their own text (spec-27).
/// `false` keeps the served lane byte-for-byte spec-26's; relation matching is
/// an explicit opt-in (`relations=true`) until spec-27's R10 frozen rule flips
/// this after being measured. Changed only by that measurement, never by
/// taste.
pub const DEFAULT_RELATION_TARGETS: bool = false;

/// Tunables for [`graph_lane_items_with`], named rather than inlined so a
/// caller can see and vary them. Defaults are derived from the measured
/// shape of the graph (spec-26 Verified Premises), not from taste — see
/// that spec's Architecture section for the basis of each number.
#[derive(Debug, Clone, Copy, PartialEq)]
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
    /// spec-27: also match relations by their own text and union their
    /// `items`. Off by default ([`DEFAULT_RELATION_TARGETS`]).
    pub relation_targets: bool,
    /// A relation matches only when at least this many distinct surviving
    /// query terms are in its match text. `1` matched 9/10 off-topic queries
    /// in spec-27's emulation ("does it to everything"); `2` matched 0/10.
    pub relation_min_terms: usize,
    /// A query term whose relation document frequency exceeds this share of
    /// all relations is too common to discriminate and is dropped (counted).
    pub relation_max_term_df_share: f64,
    /// Maximum matched relations kept, in rank order.
    pub max_relations: usize,
}

impl Default for LaneConfig {
    fn default() -> Self {
        Self {
            hops: DEFAULT_HOPS,
            per_entity_fanout: 8,
            frontier_cap: 48,
            max_extra_candidates: 200,
            hub_item_limit: 25,
            relation_targets: DEFAULT_RELATION_TARGETS,
            relation_min_terms: 2,
            relation_max_term_df_share: 0.02,
            max_relations: 10,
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
    /// spec-27: what relation matching did. All zero when
    /// [`LaneConfig::relation_targets`] is off.
    pub relations: RelationMatchStats,
}

/// Every drop relation matching makes — never silent (spec-27 R3). "The graph
/// knows a relation but cannot prove it" is different from "no relation
/// matched", so the two are counted apart.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RelationMatchStats {
    /// Distinct query terms after stopword removal, before the df cap.
    pub terms: usize,
    /// Terms dropped because their relation document frequency exceeded
    /// [`LaneConfig::relation_max_term_df_share`].
    pub common_terms_ignored: usize,
    /// Relations that satisfied the match rule, before zero-evidence
    /// exclusion and the `max_relations` cap.
    pub relations_matched: usize,
    /// Matched relations dropped by [`LaneConfig::max_relations`].
    pub relations_capped: usize,
    /// Matched relations excluded because `items` was empty.
    pub zero_evidence_skipped: usize,
    /// Matched relations none of whose items resolved in the store. Counted
    /// by `AgentMemory::graph_lane_retrieve_with`, never by the pure matcher.
    pub no_live_evidence: usize,
}

/// A relation that matched the query by its own text (spec-27 R1).
///
/// Deliberately carries no `strength`: it is a max-kept extraction value
/// saturated at 0.8-0.9, not a confidence (spec-27 R4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchedRelation {
    pub source: String,
    pub target: String,
    pub description: String,
    /// Surviving query terms found in the match text, in query order.
    pub matched_terms: Vec<String>,
    /// Item keys providing this relation (never empty here).
    pub evidence_items: Vec<String>,
}

impl MatchedRelation {
    /// The label an item cited by this relation carries in `via_relations`.
    pub fn render(&self) -> String {
        format!("{} -> {}: {}", self.source, self.target, self.description)
    }
}

/// Split text into tokens the way `entity_reader`'s whole-token test does:
/// separators are the non-alphanumeric characters normalisation keeps.
fn match_tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_' || c == '.'))
        .filter(|t| !t.is_empty())
}

/// Match a query against relations by their own text (spec-27 R1): the
/// high-level half of LightRAG's two-level retrieval.
///
/// A relation's match text is the token set of its normalised description,
/// plus its `source`/`target` keys and the tokens of those keys. A term whose
/// relation document frequency exceeds
/// [`LaneConfig::relation_max_term_df_share`] of all relations is dropped. A
/// relation matches iff at least [`LaneConfig::relation_min_terms`] distinct
/// surviving terms are in its match text. Matches rank by `(matched terms
/// desc, items.len() desc, edge_id asc)` and are capped at
/// [`LaneConfig::max_relations`]. `strength` is never read (R4).
///
/// Pure function over the records, and independent of their input order.
pub fn match_relations(
    query: &str,
    relations: &[RelationRecord],
    cfg: &LaneConfig,
) -> (Vec<MatchedRelation>, RelationMatchStats) {
    let terms = entity_reader::query_terms(query, ReaderConfig::default().stopwords);
    let mut stats = RelationMatchStats {
        terms: terms.len(),
        ..RelationMatchStats::default()
    };
    if terms.is_empty() || relations.is_empty() {
        return (Vec::new(), stats);
    }

    // Per relation: which query terms its match text contains.
    let hits: Vec<Vec<usize>> = relations
        .iter()
        .map(|r| {
            let mut text: BTreeSet<&str> = BTreeSet::new();
            let description = normalise(&r.description);
            text.extend(match_tokens(&description));
            text.insert(r.source.as_str());
            text.insert(r.target.as_str());
            text.extend(match_tokens(&r.source));
            text.extend(match_tokens(&r.target));
            terms
                .iter()
                .enumerate()
                .filter(|(_, t)| text.contains(t.as_str()))
                .map(|(i, _)| i)
                .collect()
        })
        .collect();

    let mut df = vec![0usize; terms.len()];
    for h in &hits {
        for &i in h {
            df[i] += 1;
        }
    }
    let df_limit = cfg.relation_max_term_df_share * relations.len() as f64;
    let surviving: Vec<bool> = df.iter().map(|&d| (d as f64) <= df_limit).collect();
    stats.common_terms_ignored = surviving.iter().filter(|s| !**s).count();

    let mut matched: Vec<(usize, Vec<usize>)> = Vec::new();
    for (ri, h) in hits.iter().enumerate() {
        let kept: Vec<usize> = h.iter().copied().filter(|&i| surviving[i]).collect();
        if kept.len() >= cfg.relation_min_terms {
            matched.push((ri, kept));
        }
    }
    stats.relations_matched = matched.len();

    // A zero-evidence relation cannot prove anything: skipped and counted,
    // never returned as a match with no items (R3).
    let before = matched.len();
    matched.retain(|(ri, _)| !relations[*ri].items.is_empty());
    stats.zero_evidence_skipped = before - matched.len();

    let edge =
        |r: &RelationRecord| RelationRecord::edge_id(&r.source, &r.target, &r.description, &r.kind);
    matched.sort_by(|(a, ta), (b, tb)| {
        let (ra, rb) = (&relations[*a], &relations[*b]);
        tb.len()
            .cmp(&ta.len())
            .then_with(|| rb.items.len().cmp(&ra.items.len()))
            .then_with(|| edge(ra).cmp(&edge(rb)))
    });
    let keep = matched.len().min(cfg.max_relations);
    stats.relations_capped = matched.len() - keep;
    matched.truncate(keep);

    let out = matched
        .into_iter()
        .map(|(ri, kept)| {
            let r = &relations[ri];
            MatchedRelation {
                source: r.source.clone(),
                target: r.target.clone(),
                description: r.description.clone(),
                matched_terms: kept.iter().map(|&i| terms[i].clone()).collect(),
                evidence_items: r.items.clone(),
            }
        })
        .collect();
    (out, stats)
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
    /// spec-27: `"{source} -> {target}: {description}"` for each matched
    /// relation whose `items` contain this key, in match rank order. Empty
    /// when relation matching is off.
    pub via_relations: Vec<String>,
    /// `via_relations.len()`, kept as a field so the ranking rule is visible.
    pub relation_count: usize,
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
    graph_lane_run(query, entities, relations, reader_cfg, lane)
        .map(|(items, stats, _)| (items, stats))
}

/// [`graph_lane_items_with`], also returning the relations matched by their
/// own text (spec-27) — empty unless [`LaneConfig::relation_targets`] is on.
/// The caller that needs to show them (`AgentMemory::graph_lane_retrieve_with`)
/// calls this; everything else keeps the narrower signature.
pub fn graph_lane_run(
    query: &str,
    entities: &[EntityRecord],
    relations: &[RelationRecord],
    reader_cfg: ReaderConfig,
    lane: LaneConfig,
) -> Result<(Vec<GraphLaneItem>, LaneStats, Vec<MatchedRelation>), LaneConfigError> {
    if !(1..=3).contains(&lane.hops) {
        return Err(LaneConfigError::HopsOutOfRange);
    }
    let ctx = entity_reader::context_for_query(query, entities, relations, reader_cfg);
    graph_lane_after_ctx(
        query,
        ctx,
        entities,
        relations,
        PrebuiltIndex::default(),
        lane,
    )
}

/// [`graph_lane_run`] over precomputed entity tokens (NEED-011): the seed selection is the same function,
/// matched against token sets instead of re-normalising every entity per request.
/// Undirected adjacency: entity key -> neighbour key -> summed evidence-item count across every relation (in
/// either direction, every description). Built ONCE in the snapshot (NEED-012) so a graph-lane request does
/// not rebuild it from 14 335 relations.
pub type Adjacency = BTreeMap<String, BTreeMap<String, usize>>;

/// Build the adjacency for a graph (the snapshot's copy uses this at boot; the dump path uses it per call).
pub fn build_adjacency(entities: &[EntityRecord], relations: &[RelationRecord]) -> Adjacency {
    let by_key: std::collections::HashSet<String> =
        entities.iter().map(|e| graph_key(&e.name)).collect();
    let mut adj: Adjacency = BTreeMap::new();
    for r in relations {
        if !by_key.contains(&r.source) || !by_key.contains(&r.target) {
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
    adj
}
