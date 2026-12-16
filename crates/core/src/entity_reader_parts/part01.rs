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
