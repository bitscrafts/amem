use crate::types::{MemoryItem, Metadata};

// ---------------------------------------------------------------------------
// R1 — constants
// ---------------------------------------------------------------------------

/// Prefix for a condensation's key: `condensed_key("k") ==
/// "condensed/k"`. Never the original key itself — see [`condensed_key`]'s
/// doc comment for why a distinct key is load-bearing, not cosmetic.
pub const CONDENSED_KEY_PREFIX: &str = "condensed/";

/// Tag every condensation carries, marking it as the terminal form of an
/// evicted body (never itself evicted, never a consolidation input — R12).
pub const CONDENSED_TYPE_TAG: &str = "type:condensed";

/// Tag prefix naming the original (archived) key a condensation was built
/// from: `condensed-from:<original key>`.
pub const CONDENSED_FROM_TAG_PREFIX: &str = "condensed-from:";

/// Maximum content length (in `char`s) a condensation's excerpt may carry
/// before being truncated with a trailing ellipsis. Unmeasured choice —
/// spec-08 Part B's E2 is its first evidence; do not tune it here (Part A).
pub const CONDENSED_MAX_CHARS: usize = 400;

/// Per-run cap on how many archived candidates [`crate::memory::AgentMemory::
/// run_eviction`] processes; the rest are deferred to the next run.
/// Unmeasured choice, same caveat as [`CONDENSED_MAX_CHARS`].
pub const MAX_EVICTIONS_PER_RUN: usize = 200;

// ---------------------------------------------------------------------------
// R2 — identity (fail closed)
// ---------------------------------------------------------------------------

/// The key a condensation of `original` is written under. **Never** `original`
/// itself: at that key, eviction's own `VECTORS` delete and `delete_term`
/// would destroy the condensation's own index rows, and `ITEMS[k]` +
/// `ARCHIVE[k]` coexisting is exactly the state
/// [`crate::store::redb_store::RedbStore::hard_delete_archived_unless_live`]
/// must refuse.
pub fn condensed_key(original: &str) -> String {
    format!("{CONDENSED_KEY_PREFIX}{original}")
}

/// The original (archived) key `item` claims to be a condensation of, or
/// `None` if `item` is not a well-formed condensation.
///
/// Fail-closed: **all** of the following must hold, or this returns `None`:
/// - `item` carries [`CONDENSED_TYPE_TAG`];
/// - `item` carries **exactly one** tag starting with
///   [`CONDENSED_FROM_TAG_PREFIX`], with a non-empty remainder `k`;
/// - `item.key == condensed_key(k)`.
///
/// A tag alone can never claim the R12 consolidation exemptions — a forged
/// `type:condensed` tag with no matching key shape (or a stray/duplicated
/// `condensed-from:` tag) is not a condensation.
pub fn condensation_source(item: &MemoryItem) -> Option<&str> {
    if !item.metadata.tags.iter().any(|t| t == CONDENSED_TYPE_TAG) {
        return None;
    }
    let mut matches = item
        .metadata
        .tags
        .iter()
        .filter_map(|t| t.strip_prefix(CONDENSED_FROM_TAG_PREFIX));
    let k = matches.next()?;
    if matches.next().is_some() {
        // More than one `condensed-from:` tag — ambiguous, fail closed.
        return None;
    }
    if k.is_empty() {
        return None;
    }
    if item.key != condensed_key(k) {
        return None;
    }
    Some(k)
}

/// `true` iff [`condensation_source`] returns `Some`.
pub fn is_condensation(item: &MemoryItem) -> bool {
    condensation_source(item).is_some()
}

// ---------------------------------------------------------------------------
// R3 — build (pure)
// ---------------------------------------------------------------------------

/// Build the condensation for an archived body. Pure: no store, no I/O.
///
/// - key: [`condensed_key`]`(&archived.key)`.
/// - content: `archived.content.trim()`, kept whole if its **char** count is
///   `<= CONDENSED_MAX_CHARS`; otherwise its first `CONDENSED_MAX_CHARS`
///   chars plus a trailing `…` (U+2026) — truncation is on a char boundary,
///   never a byte slice of UTF-8. If the trimmed content is empty, the
///   condensation's content is `archived.key` (a condensation must never be
///   empty — it would be unfindable by content and un-truncatable).
/// - tags: `archived`'s tags minus any stray `condensed-from:*` tag, plus
///   [`CONDENSED_TYPE_TAG`] and `condensed-from:<archived.key>`; sorted,
///   deduped.
/// - `topic`, `related_topics`, `scope`, `timestamp`, `importance`: copied
///   verbatim from `archived` — condensing does not make knowledge new, and
///   keeping the original timestamp lets ranking decay treat it as old.
pub fn build_condensation(archived: &MemoryItem) -> MemoryItem {
    let trimmed = archived.content.trim();
    let content = if trimmed.is_empty() {
        archived.key.clone()
    } else if trimmed.chars().count() <= CONDENSED_MAX_CHARS {
        trimmed.to_string()
    } else {
        let mut excerpt: String = trimmed.chars().take(CONDENSED_MAX_CHARS).collect();
        excerpt.push('\u{2026}');
        excerpt
    };

    let mut tags: Vec<String> = archived
        .metadata
        .tags
        .iter()
        .filter(|t| !t.starts_with(CONDENSED_FROM_TAG_PREFIX))
        .cloned()
        .collect();
    tags.push(CONDENSED_TYPE_TAG.to_string());
    tags.push(format!("{CONDENSED_FROM_TAG_PREFIX}{}", archived.key));
    tags.sort();
    tags.dedup();

    MemoryItem {
        key: condensed_key(&archived.key),
        content,
        metadata: Metadata {
            topic: archived.metadata.topic.clone(),
            related_topics: archived.metadata.related_topics.clone(),
            tags,
            scope: archived.metadata.scope.clone(),
            timestamp: archived.metadata.timestamp,
            importance: archived.metadata.importance,
        },
    }
}

// ---------------------------------------------------------------------------
// R4 — classification (pure)
// ---------------------------------------------------------------------------

/// What [`crate::memory::AgentMemory::run_eviction`] should do with one
/// archived candidate. See [`classify_candidate`] for the precedence rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateAction {
    /// Build and write a condensation (covers both "no condensation yet"
    /// and "condensation already live" — resume after a crash).
    Condense,
    /// `archived` is itself a condensation a human archived — the terminal
    /// form is never evicted.
    SkipArchivedCondensation,
    /// The original key is live again — corrected #5's race; the body must
    /// never be touched while its key is live.
    SkipLiveKey,
    /// This candidate's own condensation was archived by a human — do not
    /// silently re-create it; keep the body.
    SkipCondensationArchived,
    /// A live item exists at the condensation key, but it is not a
    /// condensation of THIS archived item (key squatting) — refuse to
    /// overwrite someone else's item.
    SkipKeySquatted,
}

/// Classify one archived candidate. Pure: no store, no I/O — callers supply
/// every fact this function needs as plain arguments.
///
/// First match wins, in this order:
/// 1. [`is_condensation`]`(archived)` -> [`CandidateAction::SkipArchivedCondensation`].
/// 2. `live_same_key` -> [`CandidateAction::SkipLiveKey`].
/// 3. `condensation_archived` -> [`CandidateAction::SkipCondensationArchived`].
/// 4. `live_condensation` is `Some(c)` whose [`condensation_source`] does
///    NOT name `archived.key` -> [`CandidateAction::SkipKeySquatted`].
/// 5. else -> [`CandidateAction::Condense`].
pub fn classify_candidate(
    archived: &MemoryItem,
    live_same_key: bool,
    live_condensation: Option<&MemoryItem>,
    condensation_archived: bool,
) -> CandidateAction {
    if is_condensation(archived) {
        return CandidateAction::SkipArchivedCondensation;
    }
    if live_same_key {
        return CandidateAction::SkipLiveKey;
    }
    if condensation_archived {
        return CandidateAction::SkipCondensationArchived;
    }
    if let Some(c) = live_condensation
        && condensation_source(c) != Some(archived.key.as_str())
    {
        return CandidateAction::SkipKeySquatted;
    }
    CandidateAction::Condense
}

// ---------------------------------------------------------------------------
// R5 — proof (pure)
// ---------------------------------------------------------------------------

/// Is `expected` (the condensation the runner just tried to write) durably
/// proven, in BOTH systems? Pure: no store, no I/O — callers supply the
/// facts.
///
/// `stored` must be `Some(s)` with `s.key`, `s.content`, and
/// `s.metadata.tags` equal to `expected`'s, AND
/// `condensation_source(s) == condensation_source(expected)`, AND
/// `fulltext_has_committed_doc`.
///
/// Both systems are required: a redb row without a committed BM25 doc is
/// the C68/C71 unreachable-write shape; a BM25 doc without a redb row is
/// the C75 ghost-doc shape. Neither alone is proof the body may safely go.
pub fn condensation_proven(
    expected: &MemoryItem,
    stored: Option<&MemoryItem>,
    fulltext_has_committed_doc: bool,
) -> bool {
    let Some(stored) = stored else {
        return false;
    };
    if stored.key != expected.key {
        return false;
    }
    if stored.content != expected.content {
        return false;
    }
    if stored.metadata.tags != expected.metadata.tags {
        return false;
    }
    if condensation_source(stored) != condensation_source(expected) {
        return false;
    }
    fulltext_has_committed_doc
}

// ---------------------------------------------------------------------------
// R9 — counters
// ---------------------------------------------------------------------------

/// Every outcome of one [`crate::memory::AgentMemory::run_eviction`] run, in
/// exactly one counter.
///
/// Invariants (asserted by `every_candidate_lands_in_exactly_one_counter` in
/// `integration_evict.rs`):
/// - **I1** `candidates == deferred + vanished + skipped_archived_condensation
///   + skipped_live_key + skipped_condensation_archived + skipped_key_squatted
///   + attempted`
/// - **I2** `attempted == condense_failures + unproven + evicted +
///   evict_live_raced + evict_not_archived + evict_failures`
/// - **I3** `condensations_written + condensations_rewritten == attempted -
///   condense_failures`
/// - **I4** `evicted_keys.len() == evicted`
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EvictionReport {
    /// Archived keys past `grace_days`, before the per-run budget.
    pub candidates: usize,
    /// Candidates beyond [`MAX_EVICTIONS_PER_RUN`], left for the next run.
    pub deferred: usize,
    /// A candidate whose `ARCHIVE` row was gone by the time it was read.
    pub vanished: usize,
    pub skipped_archived_condensation: usize,
    pub skipped_live_key: usize,
    pub skipped_condensation_archived: usize,
    pub skipped_key_squatted: usize,
    /// Candidates for which a condensation write was attempted.
    pub attempted: usize,
    pub condensations_written: usize,
    pub condensations_rewritten: usize,
    pub condense_failures: usize,
    /// A written condensation that failed [`condensation_proven`] — the body
    /// stays archived, the condensation stays live.
    pub unproven: usize,
    pub evicted: usize,
    /// The guarded delete's gate saw the original key live again (raced with
    /// a concurrent write) — refused, body still archived.
    pub evict_live_raced: usize,
    /// The guarded delete's gate found nothing archived at that key anymore.
    pub evict_not_archived: usize,
    pub evict_failures: usize,
    /// Keys whose archived body was hard-deleted this run.
    pub evicted_keys: Vec<String>,
}
