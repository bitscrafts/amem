use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

/// A canonical entity node, as persisted in the `ENTITY` table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct EntityRecord {
    /// Display name as the extractor wrote it (first mention wins, so the
    /// casing the corpus uses survives normalisation).
    pub name: String,
    /// Entity type, upper-cased: `TOOL`, `PROJECT`, `CONCEPT`, `METRIC`, ...
    pub entity_type: String,
    /// Merged description. Mentions are appended rather than overwritten: a
    /// second item's description of the same entity is genuine extra evidence,
    /// and GraphRAG's own design keeps per-entity description lists for exactly
    /// this reason.
    pub description: String,
    /// Number of distinct ITEMS that mention this entity — the item degree, not
    /// the occurrence count. This distinction was a measured defect in the
    /// lexical graph (its `df` counted occurrences and wrongly retired 63
    /// concepts), so it is explicit here.
    pub item_degree: u32,
    /// Item keys that mention this entity, sorted for determinism.
    pub items: Vec<String>,
    /// Edge degree across `RELATION` (in + out), filled by aggregation.
    pub relation_degree: u32,
}

impl EntityRecord {
    /// True when the record carries enough to be useful to a reader: a name and
    /// a description. A node with a name and no description adds a hop without
    /// adding knowledge, so the reader is allowed to skip it.
    pub fn is_described(&self) -> bool {
        !self.name.trim().is_empty() && !self.description.trim().is_empty()
    }
}

/// A typed, weighted relation between two entities, as persisted in `RELATION`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RelationRecord {
    /// Normalised key of the source entity.
    pub source: String,
    /// Normalised key of the target entity.
    pub target: String,
    /// Relationship description as extracted (why the two are related).
    pub description: String,
    /// The edge kind. `related` is the LLM-extracted corpus relation; the code graph (spec-33) uses
    /// `contains` (file -> symbol, symbol -> nested), `calls`, `imports` and `case_of` (variant -> enum).
    /// It is part of the edge identity, so one pair may carry `calls` and `imports` without collapsing.
    #[serde(default = "default_relation_kind")]
    pub kind: String,
    /// Strength in `[0.0, 1.0]`; when the same pair is seen again the maximum is
    /// kept (a stronger claim is better evidence than a weaker one).
    pub strength: f64,
    /// Item keys providing this relation, sorted. Evidence, not decoration:
    /// the reader cites these so an answer can be traced to source items.
    pub items: Vec<String>,
}

/// The default [`RelationRecord::kind`] for a relation that predates the field: the LLM-extracted
/// corpus relation. Kept as a function so serde can name it.
pub fn default_relation_kind() -> String {
    RELATION_KIND_RELATED.to_string()
}

/// The kind of an LLM-extracted corpus relation, and the code-graph kinds (spec-33).
pub const RELATION_KIND_RELATED: &str = "related";
pub const RELATION_KIND_CONTAINS: &str = "contains";
pub const RELATION_KIND_CALLS: &str = "calls";
pub const RELATION_KIND_IMPORTS: &str = "imports";
pub const RELATION_KIND_CASE_OF: &str = "case_of";
/// NEED-010: a corpus entity (a memory item's extracted entity) that names a code symbol. Stored as an edge
/// so the two graphs are one, excluded from the corpus readers (they read `related` only).
pub const RELATION_KIND_MENTIONS: &str = "mentions";

impl RelationRecord {
    /// The multigraph edge id. Relations are directional and multi-edged: the
    /// same pair may legitimately carry two different descriptions from two
    /// items, and collapsing them would lose the second. The description is
    /// therefore part of the identity — and so is the KIND, because the same
    /// pair can be both `calls` and `imports` in the code graph.
    pub fn edge_id(source: &str, target: &str, description: &str, kind: &str) -> String {
        format!(
            "{source}\u{1}{target}\u{1}{kind}\u{1}{}",
            normalise(description)
        )
    }
}

/// Normalise an entity name into its canonical key.
///
/// Lowercase, collapse internal whitespace, and strip surrounding punctuation so
/// `"PI 0.2.0"`, `"pi 0.2.0"` and `"pi  0.2.0"` are one node. Hyphens and dots
/// are PRESERVED: `agent-memory` and `amem-hold` are real distinct names in this
/// corpus, and stripping the separator would merge unrelated things.
/// Whether `name` is a CODE node: `repo:path` (a file) or `repo:path::symbol` (a symbol).
///
/// Code node identity is CASE-SENSITIVE (F11, 2026-12-15): Rust allows `struct Gadget` and `fn gadget`
/// side by side (different namespaces), and `normalise` lowercases them into one key, merging two entities.
pub fn is_code_node(name: &str) -> bool {
    if name.contains("::") {
        return true;
    }
    match name.split_once(':') {
        Some((repo, rest)) => {
            !repo.is_empty() && !repo.chars().any(char::is_whitespace) && rest.contains('/')
        }
        None => false,
    }
}

/// The identity key of a name: `normalise` for a corpus name, the EXACT trimmed name for a code node.
/// Every reader, edge endpoint and store key must go through this so the two agree.
pub fn graph_key(name: &str) -> String {
    if is_code_node(name) {
        name.trim().to_string()
    } else {
        normalise(name)
    }
}

pub fn normalise(name: &str) -> String {
    let lowered = name.trim().to_lowercase();
    let mut out = String::with_capacity(lowered.len());
    let mut last_space = false;
    for ch in lowered.chars() {
        if ch.is_whitespace() {
            if !last_space && !out.is_empty() {
                out.push(' ');
            }
            last_space = true;
        } else if ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.' | '/' | ':' | '+') {
            out.push(ch);
            last_space = false;
        }
        // Any other punctuation (`*`, quotes, brackets) is dropped rather than
        // becoming part of an identity.
    }
    out.trim_end().to_string()
}

/// Accumulator that folds many per-item extractions into one coherent graph.
///
/// Built to be fed item by item, so a partial corpus produces a valid partial
/// graph rather than requiring the whole corpus before anything is usable.
#[derive(Debug, Default)]
pub struct GraphBuilder {
    entities: BTreeMap<String, EntityRecord>,
    relations: BTreeMap<String, RelationRecord>,
    /// Mentions per entity, to keep `items` sorted and deduplicated cheaply.
    items_by_entity: HashMap<String, BTreeSet<String>>,
    items_by_relation: HashMap<String, BTreeSet<String>>,
}

impl GraphBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Fold one item's extraction in.
    ///
    /// `item_key` is the provenance for every entity and relation found here;
    /// entities appearing in several items merge into one node.
    pub fn add_item(
        &mut self,
        item_key: &str,
        entities: &[(String, String, String)], // (name, type, description)
        relations: &[(String, String, String, f64)], // (source, target, desc, strength)
    ) {
        for (name, etype, desc) in entities {
            let key = graph_key(name);
            if key.is_empty() {
                continue;
            }
            let entry = self
                .entities
                .entry(key.clone())
                .or_insert_with(|| EntityRecord {
                    name: name.trim().to_string(),
                    entity_type: etype.to_uppercase(),
                    ..Default::default()
                });
            // The first mention sets the name; later mentions are evidence, not
            // a rename (renaming would make the graph unstable across runs).
            if !desc.trim().is_empty() && !entry.description.contains(desc.trim()) {
                if !entry.description.is_empty() {
                    entry.description.push_str(" | ");
                }
                entry.description.push_str(desc.trim());
            }
            self.items_by_entity
                .entry(key)
                .or_default()
                .insert(item_key.to_string());
        }

        for (source, target, desc, strength) in relations {
            let (sk, tk) = (graph_key(source), graph_key(target));
            // A self-loop carries no navigational value and would inflate degree.
            if sk.is_empty() || tk.is_empty() || sk == tk {
                continue;
            }
            let id = RelationRecord::edge_id(&sk, &tk, desc, RELATION_KIND_RELATED);
            let entry = self
                .relations
                .entry(id.clone())
                .or_insert_with(|| RelationRecord {
                    source: sk,
                    target: tk,
                    description: desc.trim().to_string(),
                    kind: RELATION_KIND_RELATED.to_string(),
                    strength: *strength,
                    ..Default::default()
                });
            // Keep the strongest claim for a given edge rather than the last.
            if *strength > entry.strength {
                entry.strength = *strength;
            }
            self.items_by_relation
                .entry(id)
                .or_default()
                .insert(item_key.to_string());
        }
    }

    /// Seed a builder from an existing graph so new items fold onto it (DEF-005 / NEED-003): the
    /// incremental path an idle-hour maintenance runner uses instead of rebuilding the whole graph.
    ///
    /// Reconstructing the builder's maps from the finished records makes the merge produce exactly what
    /// one run over all items would produce (`an_incremental_merge_over_a_seeded_builder_matches_a_full_rebuild`).
    pub fn from_graph(entities: &[EntityRecord], relations: &[RelationRecord]) -> Self {
        let mut b = Self::new();
        for e in entities {
            let key = graph_key(&e.name);
            if key.is_empty() {
                continue;
            }
            b.entities.insert(key.clone(), e.clone());
            let set = b.items_by_entity.entry(key).or_default();
            for it in &e.items {
                set.insert(it.clone());
            }
        }
        for r in relations {
            let id = RelationRecord::edge_id(&r.source, &r.target, &r.description, &r.kind);
            b.relations.insert(id.clone(), r.clone());
            let set = b.items_by_relation.entry(id).or_default();
            for it in &r.items {
                set.insert(it.clone());
            }
        }
        b
    }

    /// Finalise: attach item provenance, compute degrees, drop dangling edges.
    ///
    /// A relation whose endpoint is not a known entity is DROPPED and counted —
    /// an edge to a node that does not exist would make the reader's fan-out
    /// return a name with no description, which is the failure mode that made
    /// the lexical lane's expansion look meaningful while adding nothing.
    pub fn finish(mut self) -> (Vec<EntityRecord>, Vec<RelationRecord>, GraphStats) {
        let mut stats = GraphStats::default();

        for (key, mut rec) in std::mem::take(&mut self.entities) {
            if let Some(items) = self.items_by_entity.remove(&key) {
                rec.item_degree = items.len() as u32;
                rec.items = items.into_iter().collect();
            }
            stats.entities += 1;
            self.entities.insert(key, rec);
        }

        let mut degree: HashMap<String, u32> = HashMap::new();
        let mut kept: Vec<RelationRecord> = Vec::new();
        for (id, mut rel) in std::mem::take(&mut self.relations) {
            if !self.entities.contains_key(&rel.source) || !self.entities.contains_key(&rel.target)
            {
                stats.dangling_dropped += 1;
                continue;
            }
            if let Some(items) = self.items_by_relation.remove(&id) {
                rel.items = items.into_iter().collect();
            }
            rel.strength = rel.strength.clamp(0.0, 1.0);
            *degree.entry(rel.source.clone()).or_default() += 1;
            *degree.entry(rel.target.clone()).or_default() += 1;
            kept.push(rel);
        }
        for (key, d) in &degree {
            if let Some(rec) = self.entities.get_mut(key) {
                rec.relation_degree = *d;
            }
        }
        stats.relations = kept.len();
        stats.isolated_entities = self
            .entities
            .values()
            .filter(|e| e.relation_degree == 0)
            .count();

        let entities: Vec<EntityRecord> = self.entities.into_values().collect();
        (entities, kept, stats)
    }
}

/// What a build did, reported rather than inferred — a graph that silently
/// dropped most of its edges would otherwise look like a small graph.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct GraphStats {
    pub entities: usize,
    pub relations: usize,
    /// Relations pointing at an entity no item ever declared.
    pub dangling_dropped: usize,
    /// Entities with no relations at all (they still carry a description, so
    /// they are useful as text, just not as a hop).
    pub isolated_entities: usize,
}
