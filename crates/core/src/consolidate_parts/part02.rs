/// Determine the more permissive of two [`MemoryScope`] values.
///
/// Precedence (most to least permissive): `Global` > `Shared` > `Topic`.
/// Two different `Topic` values are promoted to `Shared` containing both.
fn more_permissive_scope(a: &MemoryScope, b: &MemoryScope) -> MemoryScope {
    match (a, b) {
        (MemoryScope::Global, _) | (_, MemoryScope::Global) => MemoryScope::Global,
        (MemoryScope::Shared(a_topics), MemoryScope::Shared(b_topics)) => {
            let mut combined = a_topics.clone();
            combined.extend(b_topics.iter().cloned());
            combined.dedup();
            MemoryScope::Shared(combined)
        }
        (MemoryScope::Shared(topics), _) | (_, MemoryScope::Shared(topics)) => {
            MemoryScope::Shared(topics.clone())
        }
        (MemoryScope::Topic(a_t), MemoryScope::Topic(b_t)) => {
            if a_t == b_t {
                MemoryScope::Topic(a_t.clone())
            } else {
                MemoryScope::Shared(vec![a_t.clone(), b_t.clone()])
            }
        }
    }
}

/// Compute cosine similarity between two equal-length `f32` slices.
///
/// Returns `0.0` if either vector has zero magnitude (avoids divide-by-zero).
/// Used by the Layer 2 semantic duplicate detection pass in [`consolidate`].
/// That pass is gated on the `fastembed-onnx` feature, so without it this
/// helper has no callers — allow `dead_code` in that configuration only.
#[cfg_attr(not(feature = "fastembed-onnx"), allow(dead_code))]
#[inline]
fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    debug_assert_eq!(a.len(), b.len(), "cosine_similarity: dimension mismatch");
    let mut dot = 0.0f32;
    let mut norm_a = 0.0f32;
    let mut norm_b = 0.0f32;
    for (&ai, &bi) in a.iter().zip(b.iter()) {
        dot += ai * bi;
        norm_a += ai * ai;
        norm_b += bi * bi;
    }
    let denom = norm_a.sqrt() * norm_b.sqrt();
    if denom < f32::EPSILON {
        0.0
    } else {
        (dot / denom).clamp(-1.0, 1.0)
    }
}

// ---------------------------------------------------------------------------
// Plan application helpers (compiled only with the llm feature)
// ---------------------------------------------------------------------------

/// Summary counters produced by [`apply_plans`].
///
/// The three `*_failed`/`*_skipped` fields exist so that a plan which does
/// **not** take effect is visible rather than silent (register C23). Before
/// them, `apply_plans` had three independent paths that dropped a plan without
/// incrementing anything, so `plans_merged = 0` was indistinguishable from
/// "there was nothing to merge".
#[cfg(feature = "llm")]
#[derive(Default)]
struct ApplyPlansResult {
    merged: usize,
    archived: usize,
    tagged_conflict: usize,
    /// Plans whose `recommended_action` matched no known action, even after
    /// normalisation — the model answered with something unrecognisable.
    unrecognized: usize,
    /// Plans whose action **is** known but which the code declined to apply
    /// automatically (see [`AUTO_APPLICABLE_ACTIONS`]), or which the model
    /// itself marked `auto_resolvable: false`.
    not_auto_applicable: usize,
    /// Plans that selected `merge` and reached synthesis, but for which the
    /// merge could not be produced (LLM call failed, or the reply carried no
    /// parseable `merged_content`). Previously this was completely silent.
    merge_synthesis_failed: usize,
    /// spec-07 R12: `merge` plans skipped because the pair is a
    /// synthesis/source citation pair — never counted as
    /// `merge_synthesis_failed`.
    synthesis_merge_guarded: usize,
    /// Canonical keys rewritten by a successful `apply_merge` this run.
    /// `apply_merge` has no embedder and writes only the `redb` record
    /// (register C68); `AgentMemory::consolidate` re-indexes each of these
    /// keys (vector + fulltext + graph) after this function returns.
    merged_keys: Vec<String>,
    /// Keys that gained the `#conflict` tag via `tag_conflict_pair` this run
    /// (register C71) — see `ConsolidationReport::stale_tag_keys`.
    stale_tag_keys: Vec<String>,
    /// Register C67: plans whose write to the store FAILED.
    ///
    /// Every counter above is incremented only when its write succeeded, so
    /// before this field a failed write moved no counter at all: a plan that
    /// was applied and lost was indistinguishable from a plan that was never
    /// proposed. `archived` in particular is the dangerous one — a failed
    /// `archive_a` leaves the memory live and un-counted.
    write_failures: usize,
    /// DEF-032e: snapshot writes refused by the timestamp CAS (stale snapshot).
    skipped_stale_snapshot: usize,
}

/// The action tokens [`apply_plans`] understands.
///
/// Used both to normalise the model's answer and to classify an unrecognised
/// one, so a new action cannot be added to one list and forgotten in the
/// other.
#[cfg(feature = "llm")]
const KNOWN_ACTIONS: &[&str] = &[
    "keep_both",
    "archive_a",
    "archive_b",
    "deprecate_a",
    "deprecate_b",
    "tag_conflict",
    "merge",
];

/// The actions this code will apply automatically — the allowlist, derived in
/// code rather than taken from the model's own `auto_resolvable` claim
/// (register C23(b)).
///
/// Included:
/// - `keep_both` — a no-op; nothing is written.
/// - `tag_conflict` — additive: appends a `#conflict` tag, removes nothing.
/// - `merge` — consolidates two items and archives the absorbed one, which
///   remains recoverable for `archive_grace_days`.
///
/// Deliberately **excluded**: `archive_a`/`archive_b`/`deprecate_a`/
/// `deprecate_b`. A one-sided archive is destructive, and the model that
/// recommends it also marked `auto_resolvable: true` for **45,462 of 45,562**
/// measured plans — so its self-authorisation carries no signal at all. Those
/// plans are now counted in `not_auto_applicable` and left for a human or a
/// future review surface, rather than silently executed on the model's word.
///
/// `mark_conditional` and `update_a`/`update_b` appear in the prompt's action
/// list but are not implemented; they fall to `unrecognized` if the model
/// selects them, which is the honest report.
#[cfg(feature = "llm")]
const AUTO_APPLICABLE_ACTIONS: &[&str] = &["keep_both", "tag_conflict", "merge"];

/// Extract a canonical action token from the model's raw `recommended_action`.
///
/// The model frequently answers with **prose** rather than a bare token —
/// across 45,562 measured plans, 20 genuine `merge` answers arrived as
/// `"merge — …"` and were dropped into the `_ =>` catch-all because the
/// matcher compared with exact string equality (register C23(a)).
///
/// Returns `None` when the answer is not recognisable as any known action.
/// A leading token that merely *starts* like an action does not match
/// (`"merging"` is not `"merge"`), so this cannot manufacture a decision the
/// model did not make.
#[cfg(feature = "llm")]
fn normalize_action(raw: &str) -> Option<&'static str> {
    let lowered = raw.trim().to_ascii_lowercase();

    // Exact match first — the common, well-behaved case.
    if let Some(a) = KNOWN_ACTIONS.iter().copied().find(|a| lowered == *a) {
        return Some(a);
    }

    // Otherwise take the leading token, splitting on anything that is not
    // part of an action name (so `"merge — …"`, `"merge: because …"` and
    // `"`merge`"` all resolve), and require an exact match against it.
    let lead = lowered
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .find(|s| !s.is_empty())?;
    KNOWN_ACTIONS.iter().copied().find(|a| *a == lead)
}

/// Write the merged content into the canonical key and archive the absorbed one.
///
/// Write order: merged content first (so the canonical key is always
/// consistent), then archive.  If the archive step fails after the write, the
/// merged content is still correct — the absorbed item stays accessible and
/// will be cleaned up on the next consolidation pass.
///
/// Returns the canonical key that was rewritten. This function has no
/// embedder, so it writes only the `redb` record (register C68) — the
/// caller (`AgentMemory::consolidate`, which does have an embedder) uses the
/// returned key to re-index the vector/fulltext/graph state afterwards.
#[cfg(feature = "llm")]
async fn apply_merge(
    store: &RedbStore,
    a: &MemoryItem,
    b: &MemoryItem,
    merged: &MergedContent,
) -> crate::error::Result<(String, bool, bool)> {
    // Determine which key is canonical and which to absorb.
    let (canonical, absorbed) = if merged.canonical_key == a.key {
        (a, b)
    } else {
        (b, a)
    };

    // Build merged metadata from the canonical item.
    let mut metadata = canonical.metadata.clone();
    metadata.tags = merged.tags.clone();
    // spec-03 (opus re-review #3): the model's `merged.tags` REPLACED the
    // canonical item's tags, so a merge silently dropped `pinned` and every
    // `type:` tag — reverting the survivor to the 29.5d default and losing its
    // protection. Carry both across.
    for t in canonical
        .metadata
        .tags
        .iter()
        .filter(|t| *t == "pinned" || t.starts_with(crate::types::TYPE_TAG_PREFIX))
    {
        if !metadata.tags.iter().any(|m| m == t) {
            metadata.tags.push(t.clone());
        }
    }
    metadata.timestamp = Utc::now();

    // F03a (Opus full codebase review 2026-12-16): the canonical item's pre-merge body is preserved
    // in ARCHIVE_VERSIONS before the overwrite — previously it was replaced with the LLM text and
    // kept nowhere else.
    tokio::task::block_in_place(|| store.archive_version(canonical))?;

    // Construct and persist the merged item (overwrites canonical key in place).
    let merged_item = MemoryItem {
        key: canonical.key.clone(),
        content: merged.merged_content.clone(),
        metadata,
    };
    // DEF-032e: CAS on the canonical snapshot timestamp. A stale snapshot skips the whole
    // merge (nothing written, absorbed key NOT archived) and the caller counts it.
    let written = tokio::task::block_in_place(|| {
        store.store_item_if_timestamp(&merged_item, canonical.metadata.timestamp)
    })?;
    if !written {
        tracing::warn!(
            canonical = %canonical.key,
            "consolidation: stale snapshot — merge plan skipped (live item changed since snapshot)"
        );
        return Ok((canonical.key.clone(), false, true));
    }

    // Archive the absorbed key. F03b: a failure here is LOGGED and reported, never swallowed: the
    // canonical item has already been overwritten, so the caller must still re-index it.
    let absorbed_archived = match tokio::task::block_in_place(|| store.archive_item(&absorbed.key))
    {
        Ok(()) => true,
        Err(error) => {
            tracing::error!(
                absorbed = %absorbed.key,
                canonical = %merged_item.key,
                error = %error,
                "merge applied but archiving the absorbed key FAILED — the absorbed item is still live"
            );
            false
        }
    };

    Ok((merged_item.key, absorbed_archived, false))
}

/// Tag both items in a `tag_conflict` plan with the `#conflict` tag by
/// re-storing them with updated metadata.
///
/// Returns `(re-tagged count (0, 1, or 2), keys whose tag set actually
/// GAINED `#conflict` this call)`. The second list feeds
/// `ConsolidationReport::stale_tag_keys` (register C71): `store_item` has no
/// embedder, so it cannot refresh the fulltext `key_terms` field, which
/// indexes tags — only keys with a genuinely NEW tag need that repair; an
/// item that already carried `#conflict` was re-written but its index was
/// already correct.
#[cfg(feature = "llm")]
async fn tag_conflict_pair(
    store: &RedbStore,
    plan: &ConflictResolutionPlan,
    items_by_key: &HashMap<String, MemoryItem>,
) -> (usize, Vec<String>, usize, usize) {
    let mut count = 0usize;
    let mut newly_tagged_keys = Vec::new();
    let mut failures = 0usize;
    let mut stale = 0usize;
    for key in [&plan.key_a, &plan.key_b] {
        if let Some(item) = items_by_key.get(key.as_str()) {
            let mut updated = item.clone();
            let newly_tagged = !updated.metadata.tags.contains(&"conflict".to_string());
            if newly_tagged {
                updated.metadata.tags.push("conflict".to_string());
                updated.metadata.tags.sort();
            }
            // Register C67: a FAILED write used to move no counter at all.
            // `count` is "items that carry the tag now", so it must not be
            // incremented on failure — but the failure itself is counted.
            // The error is reduced to a `String` so the per-call failure can be
            // counted here instead of propagating out of the closure.
            let res = tokio::task::block_in_place(|| {
                store
                    .store_item_if_timestamp(&updated, item.metadata.timestamp)
                    .map_err(|e| e.to_string())
            });
            match res {
                Ok(true) => {
                    count += 1;
                    if newly_tagged {
                        newly_tagged_keys.push(updated.key.clone());
                    }
                }
                Ok(false) => {
                    stale += 1;
                    tracing::warn!(
                        key = %updated.key,
                        "consolidation: stale snapshot — conflict tag skipped (live item changed since snapshot)"
                    );
                }
                Err(e) => {
                    failures += 1;
                    tracing::warn!(
                        key = %updated.key,
                        reason = %e,
                        "conflict tag write failed — the item does NOT carry \
                         `conflict` and its index entry is unchanged"
                    );
                }
            }
        }
    }
    (count, newly_tagged_keys, failures, stale)
}
