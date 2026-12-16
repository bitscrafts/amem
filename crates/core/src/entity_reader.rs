//! The entity-graph READER: turn a text query into graph context.
//!
//! This is where the graph finally does something for a query instead of merely
//! existing. It is the third and last piece of the loop:
//!
//! ```text
//!   extract  ->  store  ->  READ        (extract + store are done)
//!                             |
//!                             +-- query text
//!                                 -> match entities by name/description
//!                                 -> one hop over typed relations
//!                                 -> return DESCRIPTIONS as context
//! ```
//!
//! ## Why this shape, and not the lexical lane's shape
//!
//! The lexical co-occurrence lane appended expansion terms to the BM25 query and
//! failed its harm gate: 29 items gained, 286 lost (ratio 0.10, bar >= 2). It
//! displaced ten hits it had already found for every one it recovered, because
//! adding co-occurring terms makes the query match OTHER items harder than the
//! target.
//!
//! This reader NEVER touches the query. It produces separate CONTEXT — typed
//! entities with their descriptions, and the relations between them — which a
//! caller adds alongside the retrieved items. Adding context cannot displace a
//! retrieval hit, because it does not participate in ranking at all. That is the
//! structural difference, not a tuning difference.
//!
//! ## What matching looks like
//!
//! Matching is lexical over entity names and descriptions, deliberately simple
//! and inspectable: a query term matches an entity when the term appears in the
//! entity's normalised name or in its description. Scoring is
//! (name match, then description match, then the entity's own connectivity), so
//! a query naming a hub ranks it above a passing mention.
//!
//! Nothing here is wired into a production query path: the module is behind the
//! `entity-graph` feature and exposes a pure function.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::entity_graph::{EntityRecord, RelationRecord, graph_key, normalise};

/// Tunables, named rather than inlined so a caller can see and vary them.
#[derive(Debug, Clone, Copy)]
pub struct ReaderConfig {
    /// Maximum entities to return as context. Smaller is better: context that
    /// is not read is no better than no context.
    pub max_entities: usize,
    /// Maximum relations to return.
    pub max_relations: usize,
    /// Stop-words ignored during query matching. Deliberately tiny — the point
    /// is to drop grammatical filler, not to filter the vocabulary.
    pub stopwords: &'static [&'static str],
}

impl Default for ReaderConfig {
    fn default() -> Self {
        Self {
            max_entities: 12,
            max_relations: 10,
            stopwords: &[
                "the", "a", "an", "of", "to", "in", "is", "are", "was", "were", "and", "or", "for",
                "on", "with", "by", "as", "at", "it", "this", "that", "how", "what", "why", "when",
                "which", "do", "does", "did", "be", "been", "from", "into",
            ],
        }
    }
}

/// One entity selected as context, with WHY it was selected — so a reader can be
/// debugged and an answer explained rather than merely displayed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextEntity {
    pub entity: EntityRecord,
    /// Query terms that matched, and where (name or description).
    pub matched_terms: Vec<String>,
    /// True when a term matched the entity's NAME rather than its description —
    /// a stronger signal, and the primary sort key.
    pub name_match: bool,
}

/// O4 (Opus full-codebase review 2026-12-16): a matched entity BY REFERENCE — the match loop no
/// longer clones every matching EntityRecord; the clone happens only for the top
/// `ReaderConfig::max_entities` that survive ranking.
struct MatchedRef<'a> {
    entity: &'a EntityRecord,
    matched_terms: Vec<String>,
    name_match: bool,
}

/// The reader's output: context to accompany retrieval results.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GraphContext {
    pub entities: Vec<ContextEntity>,
    pub relations: Vec<RelationRecord>,
    /// Query terms that matched nothing, reported so a caller can tell "the
    /// graph knows nothing here" from "the graph matched something irrelevant".
    pub unmatched_terms: Vec<String>,
}

impl GraphContext {
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    /// Render as text an LLM can consume alongside retrieved items.
    ///
    /// Deliberately plain: entity lines carry `[TYPE] Name — description`, and
    /// relation lines carry `source -> target (strength): description`. No
    /// markup, no JSON-in-prose, so it can be pasted into a prompt as-is.
    pub fn render(&self) -> String {
        let mut out = String::new();
        if !self.entities.is_empty() {
            out.push_str("Entities (typed, with descriptions):\n");
            for c in &self.entities {
                out.push_str(&format!(
                    "- [{}] {}: {}\n",
                    c.entity.entity_type,
                    c.entity.name,
                    c.entity.description.trim()
                ));
            }
        }
        if !self.relations.is_empty() {
            out.push_str("\nRelationships:\n");
            for r in &self.relations {
                out.push_str(&format!(
                    "- {} -> {} ({:.2}): {}\n",
                    r.source,
                    r.target,
                    r.strength,
                    r.description.trim()
                ));
            }
        }
        out
    }
}

/// Split a query into candidate terms.
pub fn query_terms(query: &str, stopwords: &[&str]) -> Vec<String> {
    let mut seen = HashSet::new();
    normalise(query)
        .split_whitespace()
        .filter(|t| t.chars().count() >= 2)
        .filter(|t| !stopwords.contains(t))
        .filter(|t| seen.insert((*t).to_string()))
        .map(|t| t.to_string())
        .collect()
}

/// An entity's text, normalised and split once — so a query does not re-normalise and re-split the whole
/// corpus on every request (NEED-011: `context_for_query` was measured at 30.3 ms over 8 627 entities).
#[derive(Debug, Clone, Default)]
pub struct EntityTokens {
    pub name: std::collections::HashSet<String>,
    pub desc: std::collections::HashSet<String>,
}

/// The token set `token_contains` looks for: the text normalised, split on the same separators
/// (non-alphanumeric except `-`, `_`, `.`), empty tokens dropped.
pub fn token_set(text: &str) -> std::collections::HashSet<String> {
    normalise(text)
        .split(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_' || c == '.'))
        .filter(|t| !t.is_empty())
        .map(|t| t.to_string())
        .collect()
}

/// Precompute both token sets for one entity.
pub fn entity_tokens(e: &EntityRecord) -> EntityTokens {
    EntityTokens {
        name: token_set(&e.name),
        desc: token_set(&e.description),
    }
}

/// [`context_for_query`], over precomputed token sets (`tokens[i]` belongs to `entities[i]`).
///
/// The matching rule is the original `token_contains`: a query term matches when it equals a token of the
/// name (or the whole name), else a token of the description. Everything after the match (ranking, relation
/// filter, unmatched terms) is shared with [`context_for_query`] so the two cannot drift — a parity test
/// compares them on the live store.
pub fn context_for_query_indexed(
    query: &str,
    entities: &[EntityRecord],
    relations: &[RelationRecord],
    tokens: &[&EntityTokens],
    cfg: ReaderConfig,
) -> GraphContext {
    let terms = query_terms(query, cfg.stopwords);
    if terms.is_empty() {
        return GraphContext::default();
    }
    let mut matched: Vec<MatchedRef<'_>> = Vec::new();
    let mut matched_terms: HashSet<String> = HashSet::new();
    for (i, e) in entities.iter().enumerate() {
        if !e.is_described() {
            continue;
        }
        let Some(&tk) = tokens.get(i) else {
            continue;
        };
        let mut hits: Vec<String> = Vec::new();
        let mut name_match = false;
        for t in &terms {
            if tk.name.contains(t) {
                hits.push(t.clone());
                name_match = true;
                matched_terms.insert(t.clone());
            } else if tk.desc.contains(t) {
                hits.push(t.clone());
                matched_terms.insert(t.clone());
            }
        }
        if !hits.is_empty() {
            matched.push(MatchedRef {
                entity: e,
                matched_terms: hits,
                name_match,
            });
        }
    }
    finish_context(matched, matched_terms, terms, relations, cfg)
}

/// The shared tail of both context builders: rank, truncate, keep the relations among the chosen, report the
/// terms that matched nothing.
fn finish_context(
    mut matched: Vec<MatchedRef<'_>>,
    matched_terms: HashSet<String>,
    terms: Vec<String>,
    relations: &[RelationRecord],
    cfg: ReaderConfig,
) -> GraphContext {
    matched.sort_by(|a, b| {
        b.name_match
            .cmp(&a.name_match)
            .then_with(|| b.matched_terms.len().cmp(&a.matched_terms.len()))
            .then_with(|| b.entity.relation_degree.cmp(&a.entity.relation_degree))
            .then_with(|| a.entity.name.cmp(&b.entity.name))
    });
    matched.truncate(cfg.max_entities);

    let chosen_keys: HashSet<String> = matched.iter().map(|c| graph_key(&c.entity.name)).collect();
    let mut rels: Vec<RelationRecord> = relations
        .iter()
        .filter(|r| chosen_keys.contains(&r.source) && chosen_keys.contains(&r.target))
        .cloned()
        .collect();
    rels.sort_by(|a, b| {
        b.strength
            .partial_cmp(&a.strength)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.source.cmp(&b.source))
            .then_with(|| a.target.cmp(&b.target))
    });
    rels.truncate(cfg.max_relations);

    let unmatched_terms: Vec<String> = terms
        .iter()
        .filter(|t| !matched_terms.contains(*t))
        .cloned()
        .collect();

    // O4: clone only the entities that survived ranking + truncation.
    let entities: Vec<ContextEntity> = matched
        .into_iter()
        .map(|m| ContextEntity {
            entity: m.entity.clone(),
            matched_terms: m.matched_terms,
            name_match: m.name_match,
        })
        .collect();
    GraphContext {
        entities,
        relations: rels,
        unmatched_terms,
    }
}

/// Select graph context for a query, from an in-memory graph.
///
/// Pure function over the records: no store, no I/O, so it is trivially
/// testable and its determinism is easy to see. The store-backed wrapper lives
/// in the example/CLI layer.
pub fn context_for_query(
    query: &str,
    entities: &[EntityRecord],
    relations: &[RelationRecord],
    cfg: ReaderConfig,
) -> GraphContext {
    let terms = query_terms(query, cfg.stopwords);
    if terms.is_empty() {
        return GraphContext::default();
    }

    let mut matched: Vec<MatchedRef<'_>> = Vec::new();
    let mut matched_terms: HashSet<String> = HashSet::new();

    for e in entities {
        // A node with no description adds a hop, not knowledge (the rule the
        // entity_graph module states and tests).
        if !e.is_described() {
            continue;
        }
        let name = normalise(&e.name);
        let desc = normalise(&e.description);
        let mut hits: Vec<String> = Vec::new();
        let mut name_match = false;
        for t in &terms {
            // TOKEN matching on both name and description. Raw `contains` on the
            // description let "pi" match "pipeline" — a false positive that a
            // test caught before this shipped, and exactly the class of error
            // that makes a lexical matcher useless.
            if token_contains(&name, t) {
                hits.push(t.clone());
                name_match = true;
                matched_terms.insert(t.clone());
            } else if token_contains(&desc, t) {
                hits.push(t.clone());
                matched_terms.insert(t.clone());
            }
        }
        if !hits.is_empty() {
            matched.push(MatchedRef {
                entity: e,
                matched_terms: hits,
                name_match,
            });
        }
    }

    finish_context(matched, matched_terms, terms, relations, cfg)
}

/// True when `hay` contains `needle` as a whole token (separators are the
/// non-alphanumeric characters normalisation keeps).
fn token_contains(hay: &str, needle: &str) -> bool {
    if hay == needle {
        return true;
    }
    hay.split(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_' || c == '.'))
        .any(|tok| tok == needle)
}

/// Look up an entity by exact normalised name — the "what is X" path.
pub fn entity_by_name<'a>(name: &str, entities: &'a [EntityRecord]) -> Option<&'a EntityRecord> {
    let key = graph_key(name);
    entities.iter().find(|e| graph_key(&e.name) == key)
}

/// One-hop neighbours of a named entity, strongest first. The other half of
/// "what touches X".
pub fn neighbours(name: &str, relations: &[RelationRecord], limit: usize) -> Vec<RelationRecord> {
    // F02 (Opus full review 2026-12-16): `normalise` lowercased a code node's exact key, so every
    // symbol whose path carries an uppercase letter (every `Type::method`) matched nothing.
    // `graph_key` is `normalise` for corpus names and the exact trimmed name for code nodes.
    let key = graph_key(name);
    let mut out: Vec<RelationRecord> = relations
        .iter()
        .filter(|r| r.source == key || r.target == key)
        .cloned()
        .collect();
    out.sort_by(|a, b| {
        b.strength
            .partial_cmp(&a.strength)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.source.cmp(&b.source))
    });
    out.truncate(limit);
    out
}

/// Degree histogram, for diagnosing whether a graph is a hub-and-spoke shape or
/// genuinely interconnected. A graph where almost everything has degree 1 is a
/// list, not a graph.
pub fn degree_histogram(entities: &[EntityRecord]) -> HashMap<u32, usize> {
    let mut h: HashMap<u32, usize> = HashMap::new();
    for e in entities {
        *h.entry(e.relation_degree).or_default() += 1;
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity_graph::GraphBuilder;

    /// A small graph with a name match, a description-only match, a substring
    /// trap ("Pipeline" must not answer "pi"), and a genuine relation.
    fn graph() -> (Vec<EntityRecord>, Vec<RelationRecord>) {
        let mut b = GraphBuilder::new();
        b.add_item(
            "item/a",
            &[
                (
                    "Pi".into(),
                    "TOOL".into(),
                    "An agent CLI tool launched from a shell script".into(),
                ),
                (
                    "Ollama".into(),
                    "TOOL".into(),
                    "The LLM provider pi uses".into(),
                ),
                (
                    "Agent Memory".into(),
                    "PROJECT".into(),
                    "Stores insights in redb".into(),
                ),
                (
                    "Pipeline".into(),
                    "CONCEPT".into(),
                    "An unrelated pipeline concept".into(),
                ),
            ],
            &[
                (
                    "Pi".into(),
                    "Ollama".into(),
                    "pi uses ollama as its provider".into(),
                    0.9,
                ),
                (
                    "Pi".into(),
                    "Agent Memory".into(),
                    "pi writes memories".into(),
                    0.7,
                ),
            ],
        );
        let (e, r, _) = b.finish();
        (e, r)
    }

    #[test]
    fn a_query_naming_an_entity_matches_it_by_name() {
        let (e, r) = graph();
        let ctx = context_for_query("pi", &e, &r, ReaderConfig::default());
        assert!(!ctx.is_empty(), "pi is in the graph");
        assert!(ctx.entities[0].name_match, "name match ranks first");
        assert_eq!(ctx.entities[0].entity.name, "Pi");
    }

    #[test]
    fn substring_matching_on_names_is_rejected() {
        // "pi" must not match "Pipeline": that is the class of false positive
        // that makes a lexical matcher useless.
        let (e, r) = graph();
        let ctx = context_for_query("pi", &e, &r, ReaderConfig::default());
        assert!(
            !ctx.entities.iter().any(|c| c.entity.name == "Pipeline"),
            "a substring of a name is not a name match"
        );
    }

    #[test]
    fn a_description_match_is_found_but_ranks_below_a_name_match() {
        let (e, r) = graph();
        // "provider" appears only in Ollama's description.
        let ctx = context_for_query("provider", &e, &r, ReaderConfig::default());
        assert!(!ctx.is_empty());
        assert!(!ctx.entities[0].name_match, "description-only match");
        assert_eq!(ctx.entities[0].entity.name, "Ollama");
    }

    #[test]
    fn unmatched_terms_are_reported_not_silently_dropped() {
        let (e, r) = graph();
        let ctx = context_for_query("pi zzzznotinthegraph", &e, &r, ReaderConfig::default());
        assert!(
            ctx.unmatched_terms
                .contains(&"zzzznotinthegraph".to_string())
        );
        assert!(!ctx.unmatched_terms.contains(&"pi".to_string()));
    }

    #[test]
    fn relations_returned_connect_only_shown_entities() {
        let (e, r) = graph();
        let ctx = context_for_query("pi", &e, &r, ReaderConfig::default());
        let shown: HashSet<String> = ctx
            .entities
            .iter()
            .map(|c| normalise(&c.entity.name))
            .collect();
        for rel in &ctx.relations {
            assert!(
                shown.contains(&rel.source) && shown.contains(&rel.target),
                "an edge to an unshown entity is noise"
            );
        }
    }

    #[test]
    fn a_query_of_only_stopwords_returns_nothing_rather_than_everything() {
        let (e, r) = graph();
        let ctx = context_for_query("how do the a of", &e, &r, ReaderConfig::default());
        assert!(ctx.is_empty(), "no terms -> no context, never a full dump");
    }

    #[test]
    fn a_descriptionless_entity_is_never_returned() {
        let mut b = GraphBuilder::new();
        b.add_item(
            "item/a",
            &[("ghost".into(), "CONCEPT".into(), "".into())],
            &[],
        );
        let (e, r, _) = b.finish();
        let ctx = context_for_query("ghost", &e, &r, ReaderConfig::default());
        assert!(
            ctx.is_empty(),
            "a name with no description adds a hop, not knowledge"
        );
    }

    #[test]
    fn the_reader_is_deterministic() {
        let (e, r) = graph();
        let a = context_for_query("pi agent memory provider", &e, &r, ReaderConfig::default());
        let b = context_for_query("pi agent memory provider", &e, &r, ReaderConfig::default());
        let an: Vec<_> = a.entities.iter().map(|c| c.entity.name.clone()).collect();
        let bn: Vec<_> = b.entities.iter().map(|c| c.entity.name.clone()).collect();
        assert_eq!(an, bn, "same store + same query must give the same answer");
    }

    #[test]
    fn render_produces_plain_text_with_both_sections() {
        let (e, r) = graph();
        let ctx = context_for_query("pi", &e, &r, ReaderConfig::default());
        let text = ctx.render();
        assert!(text.contains("Entities (typed, with descriptions):"));
        assert!(text.contains("[TOOL] Pi:"));
        if !ctx.relations.is_empty() {
            assert!(text.contains("Relationships:"));
            assert!(text.contains("->"));
        }
    }

    #[test]
    fn entity_by_name_uses_the_same_normalisation_as_the_graph() {
        let (e, _) = graph();
        assert!(
            entity_by_name("  PI ", &e).is_some(),
            "casing and spacing tolerated"
        );
        assert!(
            entity_by_name("agent-memory", &e).is_none(),
            "hyphen is a different name"
        );
    }

    #[test]
    fn neighbours_are_strongest_first() {
        let (_, r) = graph();
        let n = neighbours("Pi", &r, 10);
        assert_eq!(n.len(), 2);
        assert!(n[0].strength >= n[1].strength);
    }

    #[test]
    fn an_empty_graph_yields_empty_context() {
        let ctx = context_for_query("pi", &[], &[], ReaderConfig::default());
        assert!(ctx.is_empty());
    }

    /// F02 (Opus full review 2026-12-16): a code node whose key carries uppercase letters (every
    /// `Type::method`) must find its edges — `neighbours` used to lower-case the key.
    #[test]
    fn neighbours_match_code_nodes_with_uppercase_keys() {
        use crate::entity_graph::RelationRecord;
        let rel = RelationRecord {
            source: "orki-ng:crates/x/src/a.rs::Store".into(),
            target: "orki-ng:crates/x/src/a.rs::Store::open".into(),
            description: "contains".into(),
            kind: "contains".into(),
            ..Default::default()
        };
        let n = neighbours(
            "orki-ng:crates/x/src/a.rs::Store::open",
            std::slice::from_ref(&rel),
            10,
        );
        assert_eq!(n.len(), 1, "an uppercase code key must match its relation");
        assert_eq!(n[0].source, rel.source);
        // Control: a corpus name is still normalised (case-insensitive match).
        let corpus = RelationRecord {
            source: "pi".into(),
            target: "ollama".into(),
            description: "uses".into(),
            kind: "related".into(),
            ..Default::default()
        };
        assert_eq!(neighbours("Pi", &[corpus], 10).len(), 1);
    }
}
