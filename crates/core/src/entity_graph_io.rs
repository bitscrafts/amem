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
use crate::types::MemoryItem;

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

/// Entity types tuned for an agent-memory corpus (spec-13 R1). Single source of
/// truth for `examples/entity_extract_corpus.rs`'s run AND dump modes, so they
/// can never drift apart. Do NOT change these values — a changed list would
/// make newly-extracted items incomparable with the 905 already extracted.
pub const EXTRACTION_ENTITY_TYPES: &[&str] = &[
    "CONCEPT",
    "TOOL",
    "PROJECT",
    "TECHNOLOGY",
    "PERSON",
    "ORGANIZATION",
    "FILE",
    "METRIC",
];

/// Cap on how much of an item is sent (spec-13 R1). Truncation is recorded in
/// the cache so it is never silently invisible. Do NOT change this value.
pub const EXTRACTION_MAX_CHARS: usize = 6000;

/// The literal system message sent with every extraction call.
pub const EXTRACTION_SYSTEM_MESSAGE: &str = "You are a precise information extraction engine. \
                                              Return ONLY valid JSON matching the requested schema.";

/// One dumped prompt (spec-13 R1): everything an extraction call would have
/// sent, with zero LLM calls made to produce it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DumpRecord {
    pub key: String,
    pub system: String,
    pub prompt: String,
    pub truncated: bool,
}

/// Truncate `content` to `max_chars`, reporting whether truncation happened.
/// Character-counted (not byte-counted), matching the extractor's run mode.
pub fn truncate_for_extraction(content: &str, max_chars: usize) -> (String, bool) {
    let count = content.chars().count();
    if count > max_chars {
        (content.chars().take(max_chars).collect(), true)
    } else {
        (content.to_string(), false)
    }
}

/// Build the dump record for one item — byte-identical to the prompt the run
/// mode would send for the same item (spec-13 N2: dump is pure).
pub fn build_dump_record(
    builder: &graphrag_core::entity::prompts::PromptBuilder,
    key: &str,
    content: &str,
) -> DumpRecord {
    let (body, truncated) = truncate_for_extraction(content, EXTRACTION_MAX_CHARS);
    DumpRecord {
        key: key.to_string(),
        system: EXTRACTION_SYSTEM_MESSAGE.to_string(),
        prompt: builder.build_extraction_prompt(&body),
        truncated,
    }
}

/// Keys already extracted SUCCESSFULLY — the resumability skip set (spec-13
/// R1), shared by the extractor's run and dump modes so "pending" means the
/// same thing in both. Mirrors `entity_extract_corpus`'s own `read_cache`
/// skip rule: a record with `error` set is left OUT, so it is retried/dumped.
pub fn ok_keys(cache: &Path) -> HashSet<String> {
    let mut set = HashSet::new();
    let f = match std::fs::File::open(cache) {
        Ok(f) => f,
        Err(_) => return set,
    };
    for line in BufReader::new(f).lines().map_while(Result::ok) {
        if let Ok(r) = serde_json::from_str::<CacheRecord>(&line)
            && r.error.is_none()
        {
            set.insert(r.key);
        }
    }
    set
}

/// Corpus items with no successful cache record yet, in corpus order, capped
/// at `limit`. The one definition of "pending" shared by run and dump modes.
pub fn pending_items(
    items: &[MemoryItem],
    done: &HashSet<String>,
    limit: usize,
) -> Vec<MemoryItem> {
    items
        .iter()
        .filter(|i| !done.contains(&i.key))
        .take(limit)
        .cloned()
        .collect()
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

    /// T6.1 (spec-13): the measured real state (905 of 1187 covered) must
    /// print `76.2%`, never rounded up to `100%` and never a bare count.
    #[test]
    fn coverage_is_reported_not_rounded() {
        let s = EntityGraphStatus {
            items_with_entity: 905,
            items_total: 1187,
            ..Default::default()
        };
        let formatted = format!("{:.1}", s.coverage_pct());
        assert_eq!(
            formatted, "76.2",
            "905/1187 must format to 76.2, not 100 or a bare count"
        );
        assert_ne!(formatted, "100.0");
    }

    fn item(key: &str, content: &str) -> MemoryItem {
        MemoryItem {
            key: key.to_string(),
            content: content.to_string(),
            metadata: crate::types::Metadata {
                topic: "t".to_string(),
                related_topics: vec![],
                tags: vec![],
                scope: crate::types::MemoryScope::Topic("t".to_string()),
                timestamp: chrono::Utc::now(),
                importance: 0.5,
            },
        }
    }

    /// T1.1: a cache with 2 successful + 1 errored item dumps exactly the
    /// errored one -- `ok_keys` must skip only truly-successful records, and
    /// `pending_items` must filter against exactly that set.
    #[test]
    fn dump_writes_pending_prompts_and_calls_no_llm() {
        let dir = std::env::temp_dir().join(format!("eg-dump-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cache = dir.join("cache.jsonl");
        std::fs::write(
            &cache,
            concat!(
                r#"{"key":"a","entities":[],"relationships":[]}"#,
                "\n",
                r#"{"key":"b","entities":[],"relationships":[]}"#,
                "\n",
                r#"{"key":"c","error":"boom"}"#,
                "\n",
            ),
        )
        .unwrap();

        let items = vec![
            item("a", "content a"),
            item("b", "content b"),
            item("c", "content c"),
        ];
        let done = ok_keys(&cache);
        assert_eq!(done.len(), 2, "only a and b succeeded");
        let pending = pending_items(&items, &done, usize::MAX);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].key, "c");

        // Building the dump record needs no LLM client, no key, no network --
        // this call is the entire proof that dumping spends zero judge/LLM calls.
        let builder = graphrag_core::entity::prompts::PromptBuilder::new(
            EXTRACTION_ENTITY_TYPES
                .iter()
                .map(|s| s.to_string())
                .collect(),
        );
        let rec = build_dump_record(&builder, &pending[0].key, &pending[0].content);
        assert_eq!(rec.key, "c");
        assert_eq!(rec.system, EXTRACTION_SYSTEM_MESSAGE);
        assert!(rec.prompt.contains("content c"));
        assert!(!rec.truncated);

        let _ = std::fs::remove_file(&cache);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn truncate_for_extraction_reports_truncation_honestly() {
        let (body, truncated) = truncate_for_extraction("abcdef", 3);
        assert_eq!(body, "abc");
        assert!(truncated);
        let (body, truncated) = truncate_for_extraction("ab", 3);
        assert_eq!(body, "ab");
        assert!(!truncated);
    }

    /// Makes "the dump is byte-identical to what run mode sends" falsifiable
    /// rather than merely inspected: reconstructs the run path's own
    /// sequence (`truncate_for_extraction` + `EXTRACTION_SYSTEM_MESSAGE` +
    /// `builder.build_extraction_prompt`) independently of
    /// `build_dump_record`, for a SHORT item (no truncation) and a LONG one
    /// (truncated), and asserts the two agree exactly.
    #[test]
    fn dump_matches_what_run_mode_sends_for_short_and_long_items() {
        let builder = graphrag_core::entity::prompts::PromptBuilder::new(
            EXTRACTION_ENTITY_TYPES
                .iter()
                .map(|s| s.to_string())
                .collect(),
        );

        let short_content = "a short item body, well under the cap".to_string();
        let long_content = "x".repeat(EXTRACTION_MAX_CHARS + 500);

        for (content, expect_truncated) in [(&short_content, false), (&long_content, true)] {
            let dumped = build_dump_record(&builder, "k", content);

            // The run path's own sequence (entity_extract_corpus.rs's run
            // mode), reconstructed here independently of build_dump_record.
            let (run_body, run_truncated) = truncate_for_extraction(content, EXTRACTION_MAX_CHARS);
            let run_prompt = builder.build_extraction_prompt(&run_body);
            let run_system = EXTRACTION_SYSTEM_MESSAGE;

            assert_eq!(dumped.truncated, expect_truncated);
            assert_eq!(dumped.truncated, run_truncated);
            assert_eq!(dumped.system, run_system);
            assert_eq!(
                dumped.prompt, run_prompt,
                "prompt must be byte-identical to what run mode sends"
            );
        }
    }
}
