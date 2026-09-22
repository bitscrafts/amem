//! Core data model shared by every module in this crate: [`MemoryScope`],
//! [`Metadata`], and [`MemoryItem`]. See `PLAN.md`'s "Core Data Model"
//! section — these types are defined here exactly as specified there.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Visibility scope of a stored memory item, mirroring the cross-topic
/// knowledge-sharing model described in the workspace `CLAUDE.md`
/// ("Cross-Research Information Principle").
///
/// # JSON shape (custom `Serialize`/`Deserialize`)
///
/// This type intentionally does **not** use `#[derive(Serialize,
/// Deserialize)]` with serde's default externally-tagged enum
/// representation, because the REST API (`PLAN.md`'s "REST API" section)
/// specifies a flatter shape than serde's default `{"Topic": "..."}` /
/// `{"Shared": [...]}` tagged form. The wire format is:
///
/// ```json
/// { "type": "topic", "topic": "orki-orchestration" }
/// { "type": "global" }
/// { "type": "shared", "topics": ["orki-orchestration", "pi-agent-rust"] }
/// ```
///
/// i.e. a `"type"` discriminator (`"topic" | "global" | "shared"`), plus
/// either a singular `"topic"` string field (for `Topic`) or a `"topics"`
/// array field (for `Shared`); `Global` carries no extra field. This is the
/// shape `agent-memory-server`'s route handlers and `agent-memory-mcp`'s
/// tool schemas both serialize/deserialize against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryScope {
    /// Visible only within a single research topic (e.g.
    /// `"orki-orchestration"`).
    Topic(String),
    /// Visible to every topic in the workspace.
    Global,
    /// Visible to an explicit allow-list of topics (cross-pollination
    /// without full global visibility).
    Shared(Vec<String>),
}

impl Serialize for MemoryScope {
    /// Emits the `{"type": ..., "topic"|"topics": ...}` shape documented on
    /// [`MemoryScope`].
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        use serde::ser::SerializeMap;
        match self {
            MemoryScope::Topic(t) => {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("type", "topic")?;
                map.serialize_entry("topic", t)?;
                map.end()
            }
            MemoryScope::Global => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("type", "global")?;
                map.end()
            }
            MemoryScope::Shared(topics) => {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("type", "shared")?;
                map.serialize_entry("topics", topics)?;
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for MemoryScope {
    /// Parses the `{"type": ..., "topic"|"topics": ...}` shape documented
    /// on [`MemoryScope`], returning a `serde::de::Error` for unknown
    /// `"type"` discriminators or missing required fields.
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        use serde::de::{self, MapAccess, Visitor};
        use std::fmt;

        struct MemoryScopeVisitor;

        impl<'de> Visitor<'de> for MemoryScopeVisitor {
            type Value = MemoryScope;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, r#"a map with a "type" field of "topic", "global", or "shared""#)
            }

            fn visit_map<A>(self, mut map: A) -> std::result::Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut type_field: Option<String> = None;
                let mut topic_field: Option<String> = None;
                let mut topics_field: Option<Vec<String>> = None;

                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "type" => {
                            type_field = Some(map.next_value()?);
                        }
                        "topic" => {
                            topic_field = Some(map.next_value()?);
                        }
                        "topics" => {
                            topics_field = Some(map.next_value()?);
                        }
                        _ => {
                            // Ignore unknown fields.
                            map.next_value::<de::IgnoredAny>()?;
                        }
                    }
                }

                let type_str = type_field
                    .ok_or_else(|| de::Error::missing_field("type"))?;

                match type_str.as_str() {
                    "topic" => {
                        let t = topic_field
                            .ok_or_else(|| de::Error::missing_field("topic"))?;
                        Ok(MemoryScope::Topic(t))
                    }
                    "global" => Ok(MemoryScope::Global),
                    "shared" => {
                        let ts = topics_field
                            .ok_or_else(|| de::Error::missing_field("topics"))?;
                        Ok(MemoryScope::Shared(ts))
                    }
                    other => Err(de::Error::unknown_variant(
                        other,
                        &["topic", "global", "shared"],
                    )),
                }
            }
        }

        deserializer.deserialize_map(MemoryScopeVisitor)
    }
}

/// Prefix for type tags in the `tags` field.
/// Used to classify insights (e.g., "type:finding", "type:paper", "type:benchmark").
pub const TYPE_TAG_PREFIX: &str = "type:";

/// Helper function to construct a type tag from a type string.
///
/// # Example
///
/// ```ignore
/// type_tag("finding") // => "type:finding"
/// ```
pub fn type_tag(t: &str) -> String {
    format!("{}{}", TYPE_TAG_PREFIX, t)
}

/// Metadata attached to every stored [`MemoryItem`].
///
/// Field-for-field match of `PLAN.md`'s "Core Data Model" spec.
///
/// For recommended content structure and formatting guidelines,
/// see `docs/agent-memory/content-format.md`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Metadata {
    /// Primary research topic this item belongs to (always set, even for
    /// `Global`/`Shared` scope items — used for provenance/attribution).
    pub topic: String,

    /// Other topics this insight is known to be relevant to, independent of
    /// `scope` (informational — does not itself grant visibility; use
    /// `scope` for that).
    pub related_topics: Vec<String>,

    /// Free-form tags used by `store/schema.rs`'s `TAG_INDEX` multimap and
    /// `AgentMemory::retrieve_by_tag`.
    pub tags: Vec<String>,

    /// Visibility scope — see [`MemoryScope`].
    pub scope: MemoryScope,

    /// Creation/last-updated timestamp. Drives `search.rs`'s temporal decay
    /// multiplier and `consolidate.rs`'s half-life-based decay/eviction.
    pub timestamp: DateTime<Utc>,

    /// Importance score in `[0.0, 1.0]`, default `0.5`. Combined with
    /// `timestamp` by `consolidate.rs` to decide archive/evict order.
    pub importance: f32,
}

/// A single stored memory record: the primary unit persisted in the
/// `ITEMS` redb table, indexed into `VECTORS`/`PENDING_VECTORS` (via the
/// active [`crate::vector::VectorBackend`]), `TOPIC_INDEX`, `GLOBAL_KEYS`,
/// `SHARED_INDEX`, and `TAG_INDEX`, and returned from every
/// [`crate::memory::AgentMemory`] retrieval method.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryItem {
    /// Unique item key (primary key in the `ITEMS` table).
    pub key: String,
    /// The insight text itself — embedded for vector search, tokenized for
    /// `fulltext.rs` BM25 search, and concept-extracted for `graph.rs`.
    pub content: String,
    /// See [`Metadata`].
    pub metadata: Metadata,
}

// ---------------------------------------------------------------------------
// LLM conflict-resolution types (always compiled; `llm` feature gates the
// Ollama client but these DTOs are used in ConsolidationReport unconditionally
// so that the REST layer does not need feature flags on its serialisation).
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// LLM merge-synthesis types
// ---------------------------------------------------------------------------

/// Output of the LLM merge synthesiser for a `(key_a, key_b)` pair.
///
/// Produced by [`crate::llm::validator::MergeSynthesiser::synthesise`]
/// when `recommended_action == "merge"` during the `apply_plans` step in
/// `consolidate.rs`. All fields are strings (parsed from LLM JSON output).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergedContent {
    /// The synthesised merged insight text — combination of both items.
    pub merged_content: String,
    /// Canonical key chosen to keep; the other key's item will be archived.
    /// Normalised to one of the two actual item keys (not "a"/"b" strings).
    pub canonical_key: String,
    /// Tags to apply to the merged item (superset of both items' tags as
    /// suggested by the LLM).
    pub tags: Vec<String>,
}

impl MergedContent {
    /// Parse a [`MergedContent`] from the LLM JSON response.
    ///
    /// Normalises `canonical_key` from any of `"a"`, `"b"`, `key_a`, or
    /// `key_b` to one of the two actual key strings.  Defaults to `key_b`
    /// for any unrecognised value (safe fallback — the merge still proceeds
    /// with key_b as canonical).
    pub fn from_json(
        key_a: &str,
        key_b: &str,
        json: &serde_json::Value,
    ) -> Option<Self> {
        let obj = json.as_object()?;
        let merged_content = obj.get("merged_content")?.as_str()?.to_string();
        let raw_canonical = obj
            .get("canonical_key")
            .and_then(|v| v.as_str())
            .unwrap_or("b");
        let canonical_key = canonical_key_from_json(raw_canonical, key_a, key_b);
        let tags = obj
            .get("tags")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| t.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            merged_content,
            canonical_key,
            tags,
        })
    }
}

/// Normalise a raw `canonical_key` string from the LLM to one of the two
/// actual item keys.
///
/// The LLM may return `"a"`, `"b"`, the full `key_a`, or the full `key_b`.
/// Any unrecognised value defaults to `key_b` (safe fallback).
pub(crate) fn canonical_key_from_json(raw: &str, key_a: &str, key_b: &str) -> String {
    match raw {
        "a" => key_a.to_string(),
        "b" => key_b.to_string(),
        s if s == key_a => key_a.to_string(),
        s if s == key_b => key_b.to_string(),
        _ => key_b.to_string(),
    }
}

/// A single resolution option proposed by the LLM conflict validator.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ResolutionOption {
    /// Action label, one of: `archive_a`, `archive_b`, `merge`, `tag_conflict`,
    /// `keep_both`, `mark_conditional`, `deprecate_a`, `deprecate_b`.
    pub action: String,
    /// LLM-generated rationale for choosing this action.
    pub reasoning: String,
}

/// Full conflict-resolution plan produced by the LLM validator for a single
/// `(key_a, key_b)` candidate pair.
///
/// Only generated when the `llm` feature is enabled and an LLM config is
/// provided; the field `ConsolidationReport::conflict_plans` is always
/// present but will be empty when LLM validation was not performed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConflictResolutionPlan {
    /// Key of the first item in the pair.
    pub key_a: String,
    /// Key of the second item in the pair.
    pub key_b: String,
    /// Whether the LLM judged this to be a genuine semantic conflict.
    pub is_real_conflict: bool,
    /// Conflict classification: `temporal`, `contextual`, `evidential`,
    /// `fundamental`, or `false_positive`.
    pub conflict_type: String,
    /// LLM's confidence in its assessment `[0.0, 1.0]`.
    pub confidence: f64,
    /// Human-readable explanation from the LLM.
    pub explanation: String,
    /// All resolution options the LLM proposed.
    pub resolution_options: Vec<ResolutionOption>,
    /// The LLM's recommended resolution action.
    pub recommended_action: String,
    /// Whether this conflict can be auto-resolved without human review.
    pub auto_resolvable: bool,
}

impl ConflictResolutionPlan {
    /// Parse a [`ConflictResolutionPlan`] from the JSON object returned by
    /// the LLM.  Returns `None` if any required field is absent or
    /// mis-typed — callers should treat `None` as an LLM formatting failure
    /// and skip the pair rather than hard-erroring.
    pub fn from_json(key_a: &str, key_b: &str, json: &serde_json::Value) -> Option<Self> {
        let obj = json.as_object()?;
        let is_real_conflict = obj.get("is_real_conflict")?.as_bool()?;
        let conflict_type = obj.get("conflict_type")?.as_str()?.to_string();
        let confidence = obj.get("confidence")?.as_f64()?;
        let explanation = obj.get("explanation")?.as_str()?.to_string();
        let recommended_action = obj.get("recommended_action")?.as_str()?.to_string();
        let auto_resolvable = obj.get("auto_resolvable")?.as_bool()?;

        let resolution_options = obj
            .get("resolution_options")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        let o = item.as_object()?;
                        Some(ResolutionOption {
                            action: o.get("action")?.as_str()?.to_string(),
                            reasoning: o.get("reasoning")?.as_str()?.to_string(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        Some(Self {
            key_a: key_a.to_string(),
            key_b: key_b.to_string(),
            is_real_conflict,
            conflict_type,
            confidence,
            explanation,
            resolution_options,
            recommended_action,
            auto_resolvable,
        })
    }
}

// ---------------------------------------------------------------------------
// Catalog and UI types (returned from retrieval operations, not persisted)
// ---------------------------------------------------------------------------

/// Catalog entry: a summary of a stored [`MemoryItem`] with extracted
/// metadata (title, insight type, filtered tags) suitable for listing and
/// browsing.
///
/// Used by the `/v1/memory/catalog` REST endpoint and corresponding MCP tool.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogEntry {
    /// Item's unique key.
    pub key: String,

    /// Title extracted from content: the first non-empty line with leading
    /// `#` markdown heading markers and whitespace stripped. Fallback to the
    /// first 60 chars of content if no heading is found.
    pub title: String,

    /// Insight type extracted from the first `type:*` tag in the item's
    /// tags list (value after "type:"). `None` if no type tag is present.
    pub insight_type: Option<String>,

    /// All tags EXCEPT those starting with `type:` (type tags are moved to
    /// `insight_type`). Preserves order from the original tags list.
    pub tags: Vec<String>,

    /// Importance score in `[0.0, 1.0]`.
    pub importance: f32,

    /// Item's timestamp (used for sorting).
    pub timestamp: DateTime<Utc>,
}

/// Outcome of an upsert operation: either the item was newly created, or
/// an existing item was enriched with new content/tags.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum UpsertOutcome {
    /// A new item was created (key did not exist previously).
    Created(String),

    /// An existing item was enriched: content and tags merged, importance
    /// maximized, timestamp updated.
    Enriched(String),
}

impl UpsertOutcome {
    /// Returns the item key from either outcome variant.
    pub fn key(&self) -> &str {
        match self {
            UpsertOutcome::Created(k) | UpsertOutcome::Enriched(k) => k,
        }
    }

    /// Returns a string representation of the outcome: "created" or "enriched".
    pub fn as_str(&self) -> &'static str {
        match self {
            UpsertOutcome::Created(_) => "created",
            UpsertOutcome::Enriched(_) => "enriched",
        }
    }
}

// ---------------------------------------------------------------------------
// Lint pass types (returned from consolidation, not persisted)
// ---------------------------------------------------------------------------

/// Kind of issue detected by the lint pass in consolidation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LintIssueKind {
    /// Item has no tags and no related_topics and is scoped to a single topic
    /// (orphaned, no connections to other topics or concepts).
    Orphan,

    /// Item has importance > 0.8 and is older than 90 days (old high-value
    /// items that may need review or archival).
    HighImportanceStale,

    /// Item has no tag starting with "type:" (unclassified insight).
    MissingType,
}

/// A single lint issue detected during the consolidation pass.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LintIssue {
    /// Key of the item that triggered this issue.
    pub key: String,

    /// Kind of issue (Orphan, HighImportanceStale, MissingType).
    pub kind: LintIssueKind,

    /// Human-readable description of the issue and suggested remediation.
    pub description: String,
}

// ---------------------------------------------------------------------------
// spec-04: read-side usage counters
// ---------------------------------------------------------------------------

/// Maximum usage increments recorded for one item in one calendar day (UTC).
///
/// Bounds the two ways a counter corrupts: an agent calling the same query in a
/// loop, and a genuinely hot query whose top-k never changes. A linear reward
/// would let either dominate the signal.
pub const USAGE_DAILY_INCREMENT_CAP: u8 = 3;

/// How one item has been used, as observed at the read path.
///
/// Stored in its own redb table ([`crate::store::schema::USAGE`]) rather than on
/// [`Metadata`] because items are bincode-serialised whole, so a new field on
/// `Metadata` would invalidate every existing row.
///
/// This type is **observational only** (spec-04): nothing in the ranking, decay,
/// archive or importance paths reads it yet. Consuming it is a separate change,
/// kept separate so its effect is measurable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageRecord {
    /// Times this item appeared in results actually returned to a caller
    /// (counted after the `k` cut, never for candidates ranked below it).
    pub surfaced: u32,
    /// Times this item was fetched directly by key.
    pub read: u32,
    /// Unix seconds (UTC) of the most recent surfacing.
    pub last_surfaced: Option<i64>,
    /// Unix seconds (UTC) of the most recent direct read.
    pub last_read: Option<i64>,
    /// Days since the Unix epoch for the day these increments belong to, used
    /// to enforce the per-day cap.
    pub day_bucket: u16,
    /// Increments recorded in `day_bucket`; reset when the day rolls over.
    pub day_increments: u8,
}

impl Default for UsageRecord {
    fn default() -> Self {
        Self {
            surfaced: 0,
            read: 0,
            last_surfaced: None,
            last_read: None,
            day_bucket: 0,
            day_increments: 0,
        }
    }
}

/// Which counter an increment targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageKind {
    /// The item was returned to a caller (it survived the `k` cut).
    Surfaced,
    /// The item was fetched directly by key.
    Read,
}

impl UsageRecord {
    /// Record one increment of `kind` observed at `now` (Unix seconds, UTC).
    ///
    /// Returns `true` when the increment was applied, `false` when the
    /// per-day cap suppressed it. Callers use the return value only for
    /// counting suppressed events; nothing else depends on it.
    ///
    /// Cap semantics: at most [`USAGE_DAILY_INCREMENT_CAP`] increments per
    /// **calendar day (UTC)**, counted across both kinds together — the cap
    /// bounds how much one item can influence a day's signal, and mixing the
    /// kinds would let a caller double it by alternating.
    pub fn note(&mut self, kind: UsageKind, now: i64) -> bool {
        let day = day_bucket_for(now);
        // A different day (or a backwards clock) starts a fresh bucket; clock
        // skew must never panic, so `!=` rather than `<`.
        if day != self.day_bucket {
            self.day_bucket = day;
            self.day_increments = 0;
        }
        if self.day_increments >= USAGE_DAILY_INCREMENT_CAP {
            return false;
        }
        self.day_increments += 1;
        match kind {
            UsageKind::Surfaced => {
                self.surfaced = self.surfaced.saturating_add(1);
                self.last_surfaced = Some(now);
            }
            UsageKind::Read => {
                self.read = self.read.saturating_add(1);
                self.last_read = Some(now);
            }
        }
        true
    }
}

/// Days since the Unix epoch for the UTC calendar day containing `unix_secs`.
///
/// `u16` is ample: it overflows in the year 2180.
pub fn day_bucket_for(unix_secs: i64) -> u16 {
    // Floor division so pre-epoch instants bucket downwards, not towards zero.
    let days = unix_secs.div_euclid(86_400);
    days.clamp(0, u16::MAX as i64) as u16
}
