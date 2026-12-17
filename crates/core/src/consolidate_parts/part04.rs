// ---------------------------------------------------------------------------
// Type-inference backfill (research doc #2 S1, register C36).
//
// The nightly lint pass re-flags the same `MissingType` issues every night —
// 763 items at measurement time, 751 in the latest run — because nothing ever
// writes a type. This pass fixes the writer, not the report.
// ---------------------------------------------------------------------------

/// Conservative `type:*` inference for one untyped item, from evidence the
/// item itself carries: its key path segments and its existing tags.
///
/// Rules, in priority order (first match wins):
///   1. An existing tag names the type directly (`finding`, `paper`,
///      `spec`, `benchmark`, `incident`, `ops`, `decision`, `insight`,
///      `review`, `experiment`, `fix`, `task`) → `type:<tag>`. Empirically
///      the dominant signal: `#spec` (337), `#task` (408), `#fix` etc.
///      measured across the untyped population on 2026-09-21.
///   2. A key path segment that is itself a type word
///      (`finding/`, `incident/`, `ops/`, `fix/`, `rules/`, `specs/`,
///      `review/`, `research/`, `experiment/`) → `type:<singular>` —
///      measured on the same corpus as the second-strongest signal
///      (e.g. `workspace/specs` 372 items, `hermes/rules` 69).
///   3. An activity-ledger key (`workspace/activity/...`) → `type:activity`:
///      these are per-interaction ledger rows, a measured 492 items.
///
/// Anything else returns `None`: the item stays untyped and keeps its
/// `MissingType` lint issue. Precision over recall — a wrong `type:` tag is
/// worse than a missing one because `search_with_type` filters on it.
fn infer_type(key: &str, tags: &[String]) -> Option<String> {
    // Rule 1: a tag that IS a type name, verbatim.
    const TYPE_WORDS: &[&str] = &[
        "finding",
        "paper",
        "spec",
        "specs",
        "benchmark",
        "incident",
        "ops",
        "decision",
        "insight",
        "review",
        "experiment",
        "fix",
        "task",
        "architecture",
        "research",
        "rule",
        "rules",
        "validation",
        "strategy",
        "note",
        "doc",
    ];
    // A TYPE_WORD -> its canonical (singularised) type value.
    let canonical = |w: &str| -> String {
        match w {
            "specs" => "spec".to_string(),
            "rules" => "rule".to_string(),
            // `ops` is a word, not a plural: blind `trim_end_matches('s')`
            // produced `op`, which the retention ladder does not recognise, so
            // every typed amem/ops/... item silently fell to the default
            // half-life (opus re-review finding #1).
            "ops" => "ops".to_string(),
            other => other.trim_end_matches('s').to_string(),
        }
    };
    for tag in tags {
        let t = tag.trim_start_matches('#');
        if TYPE_WORDS.contains(&t) {
            return Some(canonical(t));
        }
    }

    // Rule 2/3: key path segments. Segment 2 (`a/b/...`) is the
    // classifier segment in every measured prefix family.
    let segments: Vec<&str> = key.split('/').collect();
    for seg in segments.iter().skip(1).take(2) {
        let seg = *seg;
        if TYPE_WORDS.contains(&seg) {
            return Some(canonical(seg));
        }
    }
    // Activity ledger keys: workspace/activity/<date>/...
    if segments.len() >= 2 && segments[0] == "workspace" && segments[1] == "activity" {
        return Some("activity".to_string());
    }
    // Item keys in a topic whose FIRST segment names the kind, used when
    // the topic itself is the family (e.g. key `research/...` in topic
    // `workspace`, `ops/...` in topic `amem`).
    if segments.len() > 1
        && segments
            .first()
            .is_some_and(|first| TYPE_WORDS.contains(first))
    {
        let first = segments.first().expect("len > 1 implies a first segment");
        return Some(canonical(first));
    }
    None
}

/// Persist inferred type tags: append `type:<t>` to each item's tags
/// (skipping items the rules could not type, and any item that already
/// carries the tag) and re-store via [`RedbStore::store_item`], which
/// refreshes `TAG_INDEX` alongside `ITEMS` — so `retrieve_by_tag` and
/// `search_with_type` see the backfilled tag immediately. `metadata.
/// timestamp` is untouched. Write errors fail loudly (`?`).
///
/// Write errors fail loudly (`?`); see `persist_rescored` for the same shape.
fn persist_inferred_types(
    store: &RedbStore,
    resolved: &mut HashMap<String, MemoryItem>,
    report: &mut ConsolidationReport,
) -> Result<()> {
    let keys: Vec<String> = resolved.keys().cloned().collect();
    for key in keys {
        let Some(item) = resolved.get(&key) else {
            continue;
        };
        let has_type = item
            .metadata
            .tags
            .iter()
            .any(|t| t.starts_with(crate::types::TYPE_TAG_PREFIX));
        if has_type {
            continue;
        }
        let Some(inferred) = infer_type(&key, &item.metadata.tags) else {
            continue;
        };
        let tag = crate::types::type_tag(&inferred);
        let mut updated = item.clone();
        // Append, never reorder: consolidation tags (#conflict) stay last.
        updated.metadata.tags.push(tag);
        // metadata.timestamp is deliberately untouched.
        // DEF-032e: CAS on that snapshot timestamp; a stale snapshot skips the rewrite.
        let written = tokio::task::block_in_place(|| {
            store.store_item_if_timestamp(&updated, item.metadata.timestamp)
        })?;
        if !written {
            tracing::warn!(key = %key, "consolidation: stale snapshot — type inference skipped");
            report.skipped_stale_snapshot += 1;
            continue;
        }
        // Register C71: `store_item` has no embedder, so the fulltext
        // `key_terms` field (which indexes tags) still reflects the
        // pre-backfill tag set. Collect the key so `AgentMemory::consolidate`
        // can re-index it via `store_insight`.
        report.stale_tag_keys.push(key.clone());
        resolved.insert(key, updated);
        report.memories_typed += 1;
    }
    Ok(())
}
