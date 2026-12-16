//! Navigation over the entity graph: a node, its neighbourhood, a path between two nodes, and the topics the graph
//! actually holds.
//!
//! WHY THIS EXISTS (2026-12-13, spec-31). The graph could already answer *a query*: `graph-context` returns a subgraph
//! — entities plus their relations — and that is what the `pre_llm_call` hook injects. What it could not do was be
//! **addressed**: name a node, walk from a neighbour you had just discovered, ask for a path, or list the topics that
//! exist. An operator's verdict on that shape was exact: *«que nos serve um grafo que não conseguimos navegar?»*.
//!
//! Everything here is a pure function over `&[EntityRecord]`/`&[RelationRecord]`, so it is testable without a store and
//! reusable from both the REST routes and the CLI. Every traversal is **bounded** and says when a bound was hit: an
//! unbounded walk over a graph that grows with the corpus is an outage waiting for a query.

use crate::entity_graph::{EntityRecord, RelationRecord};
use crate::entity_reader::{entity_by_name, neighbours};

/// DEF-004 (operator decision, 2026-12-16): a ledger/activity row is TELEMETRY, not knowledge.
///
/// The hook writes one row per tool call under `workspace/activity/…`; those rows are the bulk of the store
/// and carry no design knowledge. They stay stored (the ledger is useful), but they are excluded from the
/// coverage metric and are not to be extracted into the entity graph by the maintenance runner. The
/// alternative (option 2 of the decision: treat them as knowledge and extract everything) is recorded in
/// `docs/ops/DEF-004-LEDGER-IS-TELEMETRY-2026-12-16.md` for a later test, not adopted.
pub const TELEMETRY_KEY_PREFIX: &str = "workspace/activity/";

/// True when the item key names a telemetry row (DEF-004).
pub fn is_telemetry_key(key: &str) -> bool {
    key.starts_with(TELEMETRY_KEY_PREFIX)
}

/// Size of the entity graph and the corpus coverage split (OPS-022, DEF-004).
#[derive(Debug, Clone, serde::Serialize)]
pub struct GraphStats {
    pub entities: usize,
    pub relations: usize,
    /// Entities that carry at least one item key.
    pub entities_with_items: usize,
    /// Distinct item keys referenced by any entity (knowledge + telemetry, as stored).
    pub items_covered: usize,
    /// Every live item in the store.
    pub live_items: usize,
    pub knowledge_items: usize,
    pub telemetry_items: usize,
    /// `covered knowledge items / knowledge items`; 0.0 when the store has no knowledge items.
    pub knowledge_coverage: f64,
}

/// The coverage split: `(knowledge_items, telemetry_items, covered_knowledge)`.
pub fn coverage_split(
    all_keys: &[String],
    covered: &std::collections::HashSet<String>,
) -> (usize, usize, usize) {
    let telemetry = all_keys.iter().filter(|k| is_telemetry_key(k)).count();
    let knowledge = all_keys.len() - telemetry;
    let covered_knowledge = covered.iter().filter(|k| !is_telemetry_key(k)).count();
    (knowledge, telemetry, covered_knowledge)
}

/// One edge as seen from a node: the far end is resolved, so a caller can walk without re-deriving names.
#[derive(Debug, Clone, serde::Serialize)]
pub struct EdgeView {
    /// The far end of the edge (the node on the other side).
    pub other: String,
    /// `out` when the named node is the source, `in` when it is the target.
    pub direction: &'static str,
    /// The relation's own description — this is what makes the edge meaningful, not just "connected".
    pub description: String,
    /// Co-occurrence strength in `[0,1]`.
    pub strength: f64,
    /// The items behind the edge, so a reader can reach the evidence.
    pub items: Vec<String>,
}

/// A node and (at `depth >= 1`) its neighbourhood.
#[derive(Debug, Clone, serde::Serialize)]
pub struct NodeView {
    pub name: String,
    pub entity_type: String,
    pub description: String,
    pub item_degree: u32,
    pub relation_degree: u32,
    pub items: Vec<String>,
    pub depth: u8,
    /// Sorted strongest-first, truncated at the caller's limit.
    pub neighbours: Vec<EdgeView>,
    /// True when `limit` cut the neighbourhood — the walk is never silently partial.
    pub truncated: bool,
}

/// A node by name, with its one-hop neighbourhood.
///
/// `None` means the entity genuinely is not in the graph. An entity that exists with no edges is `Some`, with
/// `neighbours: []` — the difference matters: "unknown" and "isolated" are different answers to the same request.
pub fn node_view(
    name: &str,
    entities: &[EntityRecord],
    relations: &[RelationRecord],
    depth: u8,
    limit: usize,
) -> Option<NodeView> {
    let entity = entity_by_name(name, entities)?;
    let key = crate::entity_graph::graph_key(&entity.name);

    let (neighbours_out, truncated) = if depth == 0 {
        (Vec::new(), false)
    } else {
        let raw = neighbours(&key, relations, usize::MAX);
        let truncated = raw.len() > limit;
        let edges = raw
            .into_iter()
            .take(limit)
            .map(|r| {
                let outgoing = r.source == key;
                EdgeView {
                    other: if outgoing { r.target } else { r.source },
                    direction: if outgoing { "out" } else { "in" },
                    description: r.description,
                    strength: r.strength,
                    items: r.items,
                }
            })
            .collect();
        (edges, truncated)
    };

    Some(NodeView {
        name: entity.name.clone(),
        entity_type: entity.entity_type.clone(),
        description: entity.description.clone(),
        item_degree: entity.item_degree,
        relation_degree: entity.relation_degree,
        items: entity.items.clone(),
        depth,
        neighbours: neighbours_out,
        truncated,
    })
}

/// A shortest path between two entities, and whether the search was cut short.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PathView {
    pub from: String,
    pub to: String,
    /// `false` is a normal answer (the two entities are simply not connected within `max_hops`) — a 200, not a 404.
    pub found: bool,
    pub hops: usize,
    /// The nodes along the path, inclusive of both ends. Empty when `found` is false.
    pub nodes: Vec<String>,
    /// True when the visited-node cap stopped the search before it could conclude "no path".
    pub truncated: bool,
}

/// Breadth-first shortest path over undirected relations.
///
/// Bounded twice: by `max_hops` (the answer's depth) and by `max_visited` (the work). `truncated` distinguishes "there
/// is no path within the hops you allowed" from "I stopped looking" — collapsing those two into one empty result is how
/// a cap becomes a lie.
pub fn shortest_path(
    from: &str,
    to: &str,
    entities: &[EntityRecord],
    relations: &[RelationRecord],
    max_hops: u8,
    max_visited: usize,
) -> PathView {
    let from_key = match entity_by_name(from, entities) {
        Some(e) => crate::entity_graph::graph_key(&e.name),
        None => {
            return PathView {
                from: from.to_string(),
                to: to.to_string(),
                found: false,
                hops: 0,
                nodes: Vec::new(),
                truncated: false,
            };
        }
    };
    let to_key = crate::entity_graph::graph_key(to);

    let mut frontier: Vec<String> = vec![from_key.clone()];
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    seen.insert(from_key.clone());
    let mut parent: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut visited = 0usize;

    for hop in 0..max_hops {
        let mut next: Vec<String> = Vec::new();
        for node in &frontier {
            for r in relations {
                let other = if &r.source == node {
                    Some(r.target.clone())
                } else if &r.target == node {
                    Some(r.source.clone())
                } else {
                    None
                };
                let Some(other) = other else { continue };
                if seen.contains(&other) {
                    continue;
                }
                visited += 1;
                if visited > max_visited {
                    return PathView {
                        from: from.to_string(),
                        to: to.to_string(),
                        found: false,
                        hops: 0,
                        nodes: Vec::new(),
                        truncated: true,
                    };
                }
                seen.insert(other.clone());
                parent.insert(other.clone(), node.clone());
                if other == to_key {
                    // Reconstruct.
                    let mut chain = vec![other.clone()];
                    let mut cur = other;
                    while let Some(p) = parent.get(&cur) {
                        chain.push(p.clone());
                        cur = p.clone();
                    }
                    chain.reverse();
                    return PathView {
                        from: from.to_string(),
                        to: to.to_string(),
                        found: true,
                        hops: hop as usize + 1,
                        nodes: chain,
                        truncated: false,
                    };
                }
                next.push(other);
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }

    PathView {
        from: from.to_string(),
        to: to.to_string(),
        found: false,
        hops: 0,
        nodes: Vec::new(),
        truncated: false,
    }
}

/// A topic the graph holds, with how much of it is there.
#[derive(Debug, Clone, serde::Serialize)]
pub struct TopicEntry {
    pub topic: String,
    pub entities: usize,
    pub items: usize,
}

/// The topics present in the graph, derived from the **item keys** an entity carries.
///
/// The graph has no topic field of its own (an entity is corpus-wide by design — `graph_context.rs`'s module doc says so
/// and spec-31 does not change it). So this lists what the data can prove: the first path segment of every item key
/// behind each entity, which is exactly the `topic` a store key is written under. Reported with that caveat in the
/// response, because a derived answer must say what it was derived from.
pub fn topics(entities: &[EntityRecord]) -> Vec<TopicEntry> {
    use std::collections::BTreeMap;
    let mut by_topic: BTreeMap<
        String,
        (
            std::collections::HashSet<String>,
            std::collections::HashSet<String>,
        ),
    > = BTreeMap::new();
    for e in entities {
        for key in &e.items {
            let topic = key.split('/').next().unwrap_or(key).to_string();
            let entry = by_topic.entry(topic).or_default();
            entry.0.insert(e.name.clone());
            entry.1.insert(key.clone());
        }
    }
    by_topic
        .into_iter()
        .map(|(topic, (ents, items))| TopicEntry {
            topic,
            entities: ents.len(),
            items: items.len(),
        })
        .collect()
}

/// How a caller wants the route's `:topic` applied (DEF-003: it used to be accepted and ignored).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ScopeMode {
    /// Every entity, with the ones carrying an item under `:topic` ranked first. Today's recall, plus the topic —
    /// this is the default because the injection hook asks for `workspace` on every turn and a silent narrowing of
    /// its context would be a regression dressed as a feature.
    All,
    /// Only entities with at least one item under `:topic`, and only the relations between them.
    Topic,
}

impl ScopeMode {
    /// Parse the `scope` query parameter. Anything unrecognised is refused rather than defaulted: a caller who typed
    /// `scope=topic` and silently got `all` would be reading a scope they did not ask for.
    pub fn parse(raw: Option<&str>) -> Option<Self> {
        match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            None | Some("") | Some("all") => Some(ScopeMode::All),
            Some("topic") => Some(ScopeMode::Topic),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            ScopeMode::All => "all",
            ScopeMode::Topic => "topic",
        }
    }
}

/// The graph after `:topic` has been applied, with the counts that make the decision auditable.
#[derive(Debug, Clone)]
pub struct ScopedGraph {
    pub entities: Vec<EntityRecord>,
    pub relations: Vec<RelationRecord>,
    /// Entities carrying at least one item under the topic.
    pub in_scope: usize,
    /// Entities in the graph before scoping — `in_scope`/`total` is the effect of the scope, in numbers.
    pub total: usize,
    /// Indices into the input `entities` slice, in the order of `entities` above — so a caller that holds a
    /// per-entity array (the snapshot's token sets, NEED-011) can align it without re-deriving it.
    pub entity_order: Vec<usize>,
}

/// Apply `:topic` to the graph. `topic` is matched against the first path segment of each entity's item keys, which is
/// the segment the store writes a key under — not a substring, so `work` does not match `workspace`.
pub fn scope_graph(
    entities: &[EntityRecord],
    relations: &[RelationRecord],
    topic: &str,
    mode: ScopeMode,
) -> ScopedGraph {
    let prefix = format!("{}/", topic.trim_end_matches('/'));
    let touches = |e: &EntityRecord| e.items.iter().any(|k| k.starts_with(&prefix));
    let total = entities.len();
    let in_scope = entities.iter().filter(|e| touches(e)).count();

    match mode {
        ScopeMode::All => {
            // Stable partition: in-topic first, everything else after. Nothing is dropped, so a caller that relied on
            // the old recall still gets the same set — only the order (and therefore which `k` fit) improves.
            let mut ordered: Vec<EntityRecord> = Vec::with_capacity(total);
            let mut order: Vec<usize> = Vec::with_capacity(total);
            for (i, e) in entities.iter().enumerate() {
                if touches(e) {
                    ordered.push(e.clone());
                    order.push(i);
                }
            }
            for (i, e) in entities.iter().enumerate() {
                if !touches(e) {
                    ordered.push(e.clone());
                    order.push(i);
                }
            }
            ScopedGraph {
                entities: ordered,
                relations: relations.to_vec(),
                in_scope,
                total,
                entity_order: order,
            }
        }
        ScopeMode::Topic => {
            let mut kept: Vec<EntityRecord> = Vec::new();
            let mut order: Vec<usize> = Vec::new();
            for (i, e) in entities.iter().enumerate() {
                if touches(e) {
                    kept.push(e.clone());
                    order.push(i);
                }
            }
            let names: std::collections::HashSet<&str> =
                kept.iter().map(|e| e.name.as_str()).collect();
            let rels: Vec<RelationRecord> = relations
                .iter()
                .filter(|r| names.contains(r.source.as_str()) && names.contains(r.target.as_str()))
                .cloned()
                .collect();
            ScopedGraph {
                entities: kept,
                relations: rels,
                in_scope,
                total,
                entity_order: order,
            }
        }
    }
}

#[cfg(test)]
mod scope_tests {
    use super::*;

    fn ent(name: &str, items: &[&str]) -> EntityRecord {
        EntityRecord {
            name: name.to_string(),
            entity_type: "concept".to_string(),
            description: format!("{name} is a thing"),
            item_degree: items.len() as u32,
            items: items.iter().map(|s| s.to_string()).collect(),
            relation_degree: 0,
        }
    }

    fn rel(a: &str, b: &str, strength: f64) -> RelationRecord {
        RelationRecord {
            source: a.to_string(),
            target: b.to_string(),
            description: format!("{a} relates to {b}"),
            kind: "related".to_string(),
            strength,
            items: vec![format!("workspace/{a}")],
        }
    }

    fn graph() -> (Vec<EntityRecord>, Vec<RelationRecord>) {
        (
            vec![
                ent("amem", &["workspace/decisions/amem"]),
                ent("redb", &["amem/findings/redb"]),
                ent("orki", &["workspace/decisions/orki"]),
            ],
            vec![rel("amem", "redb", 0.9), rel("amem", "orki", 0.4)],
        )
    }

    #[test]
    fn the_topic_is_matched_on_the_key_segment_not_a_substring() {
        let (e, r) = graph();
        // `work` must NOT match `workspace/...`: a prefix check on the segment, not `starts_with("work")`.
        let scoped = scope_graph(&e, &r, "work", ScopeMode::Topic);
        assert_eq!(scoped.in_scope, 0);
        assert!(scoped.entities.is_empty());
        let ws = scope_graph(&e, &r, "workspace", ScopeMode::Topic);
        assert_eq!(ws.in_scope, 2, "amem and orki carry workspace items");
    }

    #[test]
    fn scope_topic_drops_out_of_topic_entities_and_the_edges_to_them() {
        let (e, r) = graph();
        let s = scope_graph(&e, &r, "workspace", ScopeMode::Topic);
        let names: Vec<&str> = s.entities.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, vec!["amem", "orki"]);
        // amem→redb is dropped because redb is out of scope; amem→orki survives.
        assert_eq!(s.relations.len(), 1);
        assert_eq!(s.relations[0].target, "orki");
        assert_eq!((s.in_scope, s.total), (2, 3));
    }

    #[test]
    fn scope_all_keeps_everything_and_only_reorders() {
        let (e, r) = graph();
        let s = scope_graph(&e, &r, "workspace", ScopeMode::All);
        assert_eq!(
            s.entities.len(),
            3,
            "nothing may be dropped in the default mode"
        );
        assert_eq!(s.relations.len(), 2);
        // in-topic first, so a small `k` sees the topic before the rest
        assert_eq!(s.entities[0].name, "amem");
        assert_eq!(s.entities[1].name, "orki");
        assert_eq!(s.entities[2].name, "redb");
    }

    #[test]
    fn an_unknown_scope_value_is_refused_rather_than_defaulted() {
        assert_eq!(ScopeMode::parse(None), Some(ScopeMode::All));
        assert_eq!(ScopeMode::parse(Some("topic")), Some(ScopeMode::Topic));
        assert_eq!(ScopeMode::parse(Some(" TOPIC ")), Some(ScopeMode::Topic));
        assert_eq!(
            ScopeMode::parse(Some("everything")),
            None,
            "a scope nobody honours must not be accepted"
        );
    }

    #[test]
    fn telemetry_keys_are_split_from_knowledge_in_the_coverage() {
        // DEF-004: `workspace/activity/...` rows are telemetry; the coverage counts knowledge only.
        assert!(is_telemetry_key(
            "workspace/activity/ledger/20261216/call_x"
        ));
        assert!(is_telemetry_key("workspace/activity/gate/20261216/abc"));
        assert!(!is_telemetry_key("workspace/decisions/something-20261216"));
        assert!(!is_telemetry_key("item/pi"));
        let all = vec![
            "workspace/activity/ledger/20261216/call_x".to_string(),
            "workspace/decisions/a".to_string(),
            "workspace/decisions/b".to_string(),
        ];
        let mut covered = std::collections::HashSet::new();
        covered.insert("workspace/decisions/a".to_string());
        covered.insert("workspace/activity/ledger/20261216/call_x".to_string());
        let (knowledge, telemetry, covered_knowledge) = coverage_split(&all, &covered);
        assert_eq!(knowledge, 2);
        assert_eq!(telemetry, 1);
        assert_eq!(
            covered_knowledge, 1,
            "a covered telemetry row must not count as knowledge"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ent(name: &str, items: &[&str]) -> EntityRecord {
        EntityRecord {
            name: name.to_string(),
            entity_type: "concept".to_string(),
            description: format!("{name} is a thing"),
            item_degree: items.len() as u32,
            items: items.iter().map(|s| s.to_string()).collect(),
            relation_degree: 0,
        }
    }

    fn rel(a: &str, b: &str, strength: f64) -> RelationRecord {
        RelationRecord {
            source: a.to_string(),
            target: b.to_string(),
            description: format!("{a} relates to {b}"),
            kind: "related".to_string(),
            strength,
            items: vec![format!("workspace/{a}")],
        }
    }

    fn graph() -> (Vec<EntityRecord>, Vec<RelationRecord>) {
        (
            vec![
                ent("amem", &["workspace/decisions/amem"]),
                ent("/projects/amem", &["workspace/decisions/amem"]),
                ent("redb", &["amem/findings/redb"]),
                ent("isolated", &["misc/only"]),
            ],
            vec![rel("amem", "/projects/amem", 0.9), rel("amem", "redb", 0.4)],
        )
    }

    #[test]
    fn a_node_resolves_its_far_ends_so_the_walk_can_continue() {
        let (e, r) = graph();
        let v = node_view("amem", &e, &r, 1, 10).expect("amem exists");
        assert_eq!(v.neighbours.len(), 2);
        // strongest first, and the far end is a NAME not an opaque id — that is what makes it walkable
        assert_eq!(v.neighbours[0].other, "/projects/amem");
        assert_eq!(v.neighbours[0].direction, "out");
        assert!(!v.truncated);
    }

    #[test]
    fn unknown_and_isolated_are_different_answers() {
        let (e, r) = graph();
        assert!(
            node_view("does-not-exist", &e, &r, 1, 10).is_none(),
            "unknown → None"
        );
        let iso = node_view("isolated", &e, &r, 1, 10).expect("isolated exists");
        assert!(iso.neighbours.is_empty(), "isolated → Some with no edges");
    }

    #[test]
    fn depth_zero_does_not_pay_for_the_neighbourhood() {
        let (e, r) = graph();
        let v = node_view("amem", &e, &r, 0, 10).expect("exists");
        assert!(v.neighbours.is_empty());
    }

    #[test]
    fn a_truncated_neighbourhood_says_so() {
        let (e, r) = graph();
        let v = node_view("amem", &e, &r, 1, 1).expect("exists");
        assert_eq!(v.neighbours.len(), 1);
        assert!(v.truncated, "a limit that cut the answer must be visible");
    }

    #[test]
    fn a_path_is_found_by_name_and_carries_its_hops() {
        let (e, r) = graph();
        let p = shortest_path("redb", "/projects/amem", &e, &r, 3, 1000);
        assert!(p.found);
        assert_eq!(p.hops, 2);
        assert_eq!(p.nodes, vec!["redb", "amem", "/projects/amem"]);
    }

    #[test]
    fn no_path_and_stopped_searching_are_different_answers() {
        let (e, r) = graph();
        let far = shortest_path("isolated", "redb", &e, &r, 4, 1000);
        assert!(!far.found && !far.truncated, "genuinely unconnected");

        // The control: the same search started from a node that HAS edges, with a work cap too small to conclude
        // anything. The first version of this test started at `isolated` — a node with no edges never reaches the cap
        // and correctly reports `truncated: false`, so it proved nothing about the cap. Suspect the test first.
        let capped = shortest_path("amem", "lonely", &e, &r, 4, 1);
        assert!(
            capped.truncated,
            "a cap that stopped the search must not read as 'not found'"
        );
        assert!(!capped.found);
    }

    #[test]
    fn the_topic_list_is_derived_and_says_what_it_counts() {
        let (e, _) = graph();
        let t = topics(&e);
        let workspace = t
            .iter()
            .find(|x| x.topic == "workspace")
            .expect("workspace");
        assert_eq!(workspace.entities, 2);
        assert!(t.iter().any(|x| x.topic == "amem"));
        assert!(t.iter().any(|x| x.topic == "misc"));
    }
}
