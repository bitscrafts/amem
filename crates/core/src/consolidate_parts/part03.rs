/// Apply all `auto_resolvable` plans from an LLM validation pass.
///
/// # Sequential execution
///
/// `redb` is single-writer: every `store_item`, `archive_item`, and
/// `store_item` call opens its own write transaction.  Plans are processed
/// one at a time inside the same async task to avoid any concurrent write
/// attempts.
///
/// # Parameters
///
/// - `store` — the `redb`-backed store (all writes go through its API).
/// - `plans` — the full `ConflictResolutionPlan` list; only entries with
///   `auto_resolvable == true` are acted upon.
/// - `enhancer` — the LLM enhancer, needed for "merge" action synthesis.
/// - `items_by_key` — snapshot of `MemoryItem`s built from the LLM
///   candidate pairs (used for content/metadata lookups without extra I/O).
#[cfg(feature = "llm")]
async fn apply_plans(
    store: &RedbStore,
    plans: &[ConflictResolutionPlan],
    enhancer: Option<&dyn crate::llm::validator::ConsolidationEnhancer>,
    items_by_key: &HashMap<String, MemoryItem>,
) -> ApplyPlansResult {
    let mut result = ApplyPlansResult::default();
    // F03d (Opus full codebase review 2026-12-16): a key consumed by an earlier plan (merged away
    // or archived) must not be consumed again by a later plan in the same batch.
    let mut consumed: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut skipped_consumed = 0usize;

    for plan in plans {
        // Normalise the model's answer before matching. Exact-token equality
        // dropped 20 genuine `merge` plans whose answer was prose (`"merge —
        // …"`) into the catch-all, uncounted (register C23(a)).
        let Some(action) = normalize_action(&plan.recommended_action) else {
            result.unrecognized += 1;
            continue;
        };

        // The allowlist is derived in code, NOT from the model's own
        // `auto_resolvable` claim: that field returned `true` for 45,462 of
        // 45,562 measured plans, so it carries no signal about safety
        // (register C23(b)). A plan the code declines is counted, not
        // silently dropped — including one the model itself refused
        // (`auto_resolvable: false`) for a destructive action.
        if !plan.auto_resolvable || !AUTO_APPLICABLE_ACTIONS.contains(&action) {
            result.not_auto_applicable += 1;
            continue;
        }

        // A plan touching a key an earlier plan already consumed is skipped (counted, not silent).
        if consumed.contains(&plan.key_a) || consumed.contains(&plan.key_b) {
            skipped_consumed += 1;
            continue;
        }

        match action {
            "keep_both" => {
                // No-op — both items remain unchanged. Still a successful
                // application: the plan's instruction was honoured.
            }
            "archive_a" | "deprecate_a" => {
                // Register C67: the failure branch used to be silent, so a plan
                // that was applied and LOST looked identical to a plan that was
                // never proposed — and the memory stayed live either way.
                // NOTE: unreachable by construction — `archive_a` is not in
                // `AUTO_APPLICABLE_ACTIONS` — so this is defensive, not a live
                // path. `map_err` renders the error as a `String` so the
                // failure is counted per-call instead of propagating.
                let res = tokio::task::block_in_place(|| match items_by_key.get(&plan.key_a) {
                    Some(snap) => store
                        .archive_item_if_timestamp(&plan.key_a, snap.metadata.timestamp)
                        .map_err(|e| e.to_string()),
                    None => store.archive_item(&plan.key_a).map(|_| true).map_err(|e| e.to_string()),
                });
                match res {
                    Ok(true) => result.archived += 1,
                    Ok(false) => {
                        result.skipped_stale_snapshot += 1;
                        tracing::warn!(key = %plan.key_a, action = %action, "consolidation: stale snapshot — archive plan skipped");
                    }
                    Err(e) => {
                        result.write_failures += 1;
                        tracing::warn!(
                            key = %plan.key_a, action = %action, reason = %e,
                            "archive plan failed — the item is still live"
                        );
                    }
                }
            }
            "archive_b" | "deprecate_b" => {
                let res = tokio::task::block_in_place(|| match items_by_key.get(&plan.key_b) {
                    Some(snap) => store
                        .archive_item_if_timestamp(&plan.key_b, snap.metadata.timestamp)
                        .map_err(|e| e.to_string()),
                    None => store.archive_item(&plan.key_b).map(|_| true).map_err(|e| e.to_string()),
                });
                match res {
                    Ok(true) => {
                        result.archived += 1;
                        consumed.insert(plan.key_b.clone());
                        consumed.insert(plan.key_a.clone());
                    }
                    Ok(false) => {
                        result.skipped_stale_snapshot += 1;
                        tracing::warn!(key = %plan.key_b, action = %action, "consolidation: stale snapshot — archive plan skipped");
                    }
                    Err(e) => {
                        result.write_failures += 1;
                        tracing::warn!(
                            key = %plan.key_b, action = %action, reason = %e,
                            "archive plan failed — the item is still live"
                        );
                    }
                }
            }
            "tag_conflict" => {
                let (tagged, newly_tagged_keys, failures, stale) =
                    tag_conflict_pair(store, plan, items_by_key).await;
                result.tagged_conflict += tagged;
                result.write_failures += failures;
                result.skipped_stale_snapshot += stale;
                result.stale_tag_keys.extend(newly_tagged_keys);
            }
            "merge" => {
                // Destructure into a flat Option tuple to avoid nested if-let.
                let maybe = match (
                    enhancer,
                    items_by_key.get(plan.key_a.as_str()),
                    items_by_key.get(plan.key_b.as_str()),
                ) {
                    (Some(enh), Some(a), Some(b)) => Some((enh, a, b)),
                    _ => None,
                };
                let Some((enh, a, b)) = maybe else {
                    // A merge plan whose items are not in the snapshot cannot
                    // be synthesised — previously an entirely silent path.
                    result.merge_synthesis_failed += 1;
                    continue;
                };

                // spec-07 R12: never merge a synthesis into its own source.
                if crate::synthesis::is_citation_pair(a, b) {
                    result.synthesis_merge_guarded += 1;
                    continue;
                }

                let maybe_merged = enh.synthesise_merge_status(a, b, &plan.explanation).await;
                match maybe_merged {
                    crate::llm::validator::MergeSynthesis::Skipped => {
                        // spec-39 R4: the pass budget/deadline refused the call before it started;
                        // that is already counted as skipped and must NOT count as a failure.
                    }
                    crate::llm::validator::MergeSynthesis::Failed => {
                        // Synthesis failed or returned no parseable `merged_content`
                        // (the model omits `merged_content` under a tight token
                        // budget — register C32). Counted, never silent.
                        result.merge_synthesis_failed += 1;
                    }
                    crate::llm::validator::MergeSynthesis::Merged(merged) => {
                        // F03b: apply_merge's error is handled, not swallowed with `.ok()` — a
                        // half-applied merge used to be counted as a synthesis failure while the
                        // canonical body had ALREADY been overwritten and was never re-indexed.
                        match apply_merge(store, a, b, &merged).await {
                            Ok((canonical_key, absorbed_archived, skipped_stale)) => {
                                if skipped_stale {
                                    result.skipped_stale_snapshot += 1;
                                } else {
                                    result.merged += 1;
                                    if absorbed_archived {
                                        result.archived += 1;
                                    } else {
                                        result.write_failures += 1;
                                    }
                                    consumed.insert(plan.key_a.clone());
                                    consumed.insert(plan.key_b.clone());
                                // Register C68: apply_merge has no embedder, so the
                                // rewritten key is not yet re-indexed — collect it so
                                // AgentMemory::consolidate can re-index it via
                                // store_insight after this function returns.
                                    result.merged_keys.push(canonical_key);
                                }
                            }
                            Err(error) => {
                                tracing::error!(
                                    key_a = %plan.key_a,
                                    key_b = %plan.key_b,
                                    error = %error,
                                    "merge plan FAILED while applying — counted, not swallowed"
                                );
                                result.write_failures += 1;
                            }
                        }
                    }
                }
            }
            // `KNOWN_ACTIONS` and this match are kept in step by the
            // catch-all: any action added to the const without an arm here
            // surfaces as unrecognized rather than being quietly ignored.
            _ => result.unrecognized += 1,
        }
    }

    if skipped_consumed > 0 {
        tracing::info!(
            skipped_consumed,
            "consolidate: plans skipped — their keys were already consumed by an earlier plan"
        );
    }
    result
}

/// Run one full consolidation pass over `store`/`vector`, per `opts`.
///
/// # Algorithm
///
/// 1. **Layer 1 — Lexical duplicate merge**: Jaccard similarity over
///    extracted concepts >= `opts.merge_similarity_threshold` (default 0.95).
/// 2. **Layer 2 — Semantic duplicate merge** (`fastembed-onnx` feature):
///    Cosine similarity >= `opts.cosine_merge_threshold` (default 0.92) using
///    stored ONNX embeddings retrieved via `vector.get_embedding()`.
/// 3. **Conflict detection + Layer 3 optional LLM validation**: run
///    [`crate::conflict::ConflictDetector::scan`] over same-topic items.  If
///    `enhancer` is `Some` (requires `llm` feature), candidate pairs with
///    cosine in `[cosine_llm_threshold, cosine_merge_threshold)` are forwarded
///    to the LLM for semantic validation.
/// 4. **Importance re-scoring** (opt-in, `opts.rescore_importance`): a
///    pure, LLM-free pass raises — never lowers — importance for items
///    whose concepts recur across other live items
///    (`max(current, 0.85 * score)`, idempotent).
/// 5. **Decay-based archival**: items whose decayed importance falls below
///    `opts.decay_floor` are archived.
/// 6. **Eviction**: archived items past `opts.archive_grace_days` are
///    hard-deleted.
/// 7. **Optional recalibration**: handled by `AgentMemory::consolidate`,
///    not here.
///
/// ## Lint pass
///
/// Run the lint pass over the corpus: detects orphaned items, stale
/// high-importance items, and items missing type classification.
/// This is a read-only pass — no items are modified or archived.
fn run_lint_pass(corpus: &HashMap<String, MemoryItem>) -> Result<Vec<LintIssue>> {
    let mut issues = Vec::new();
    let now = Utc::now();
    const HIGH_IMPORTANCE_THRESHOLD: f32 = 0.8;
    const STALE_DAYS_THRESHOLD: i64 = 90;

    for item in corpus.values() {
        // Rule 1: Orphan — no tags, no related_topics, Topic scope
        if item.metadata.tags.is_empty()
            && item.metadata.related_topics.is_empty()
            && matches!(&item.metadata.scope, MemoryScope::Topic(_))
        {
            issues.push(LintIssue {
                key: item.key.clone(),
                kind: LintIssueKind::Orphan,
                description:
                    "Orphaned item: no tags, no related topics, and topic-scoped. Consider adding tags or linking to related topics.".to_string(),
            });
        }

        // Rule 2: HighImportanceStale — importance > 0.8 and age > 90 days
        if item.metadata.importance > HIGH_IMPORTANCE_THRESHOLD {
            let age = now.signed_duration_since(item.metadata.timestamp);
            if age.num_days() > STALE_DAYS_THRESHOLD {
                issues.push(LintIssue {
                    key: item.key.clone(),
                    kind: LintIssueKind::HighImportanceStale,
                    description: format!(
                        "High-importance item is stale: importance {:.2}, age {} days. Review for archival or revalidation.",
                        item.metadata.importance,
                        age.num_days()
                    ),
                });
            }
        }

        // Rule 3: MissingType — no tag starting with "type:"
        if !item
            .metadata
            .tags
            .iter()
            .any(|t| t.starts_with(crate::types::TYPE_TAG_PREFIX))
        {
            issues.push(LintIssue {
                key: item.key.clone(),
                kind: LintIssueKind::MissingType,
                description: "Unclassified item: no type: tag. Consider adding a type: tag (e.g., type:finding, type:paper, type:benchmark).".to_string(),
            });
        }
    }

    Ok(issues)
}

/// Weight applied to the recurrence score when re-scoring importance:
/// a machine-derived raise can never exceed `0.85 * score < 0.85`, so it
/// can never outrank a human- or orchestrator-set high importance (R5).
/// spec-03 follow-up (opus re-review #3): which of a duplicate pair survives a
/// merge. `pinned` beats importance, because `pinned` otherwise only guarded the
/// decay path — a pinned item with the lower importance was archived by a merge,
/// silently defeating the protection.
///
/// With neither or both pinned, the higher-importance item wins (unchanged).
pub fn merge_winner_is_a(a: &crate::types::MemoryItem, b: &crate::types::MemoryItem) -> bool {
    let (pa, pb) = (
        a.metadata.tags.iter().any(|t| t == "pinned"),
        b.metadata.tags.iter().any(|t| t == "pinned"),
    );
    if pa != pb {
        return pa;
    }
    a.metadata.importance >= b.metadata.importance
}

const RESCORE_SCORE_WEIGHT: f32 = 0.85;

/// Recurrence score for an item observed alongside `others` other live
/// items: `n / (1 + n)`, strictly inside `(0, 1)` — one other item is
/// weak evidence (0.5), many are strong (approaching 1).
fn recurrence_score(others: usize) -> f32 {
    others as f32 / (1.0 + others as f32)
}

/// Pure importance re-scoring pass (R4/R5): compute, for every item in
/// `corpus`, a re-scored importance
/// `clamp(max(current, 0.85 * score), 0.0, 1.0)` where `score` derives
/// from how many OTHER live items share at least one of the item's
/// concepts. The pass raises but never lowers, and taking the maximum
/// (instead of adding) makes consecutive passes over an unchanged corpus
/// idempotent. Pure: no store, no vector backend, no LLM enhancer, no
/// I/O — callers persist the results.
///
/// Items with no concepts (or no recurring concepts) score 0 and keep
/// their current importance; nothing is archived by this pass.
fn rescored_importances(
    corpus: &HashMap<String, MemoryItem>,
    concepts_by_key: &HashMap<String, HashSet<String>>,
) -> HashMap<String, f32> {
    // O(n) recurrence index: concept -> keys of live items containing it.
    let mut concept_keys: HashMap<&str, Vec<&str>> = HashMap::new();
    for (key, concepts) in concepts_by_key {
        if !corpus.contains_key(key) {
            continue;
        }
        for concept in concepts {
            concept_keys
                .entry(concept.as_str())
                .or_default()
                .push(key.as_str());
        }
    }

    let mut out: HashMap<String, f32> = HashMap::with_capacity(corpus.len());
    for (key, item) in corpus {
        let current = item.metadata.importance;
        let mut others: HashSet<&str> = HashSet::new();
        if let Some(concepts) = concepts_by_key.get(key) {
            for concept in concepts {
                if let Some(keys) = concept_keys.get(concept.as_str()) {
                    for other in keys {
                        if *other != key.as_str() {
                            others.insert(*other);
                        }
                    }
                }
            }
        }
        let score = recurrence_score(others.len());
        // max(current, 0.85 * score): the pass RAISES but never lowers,
        // and taking the maximum (instead of adding) makes a second pass
        // over an unchanged corpus a no-op — the pass is idempotent (R5).
        let new = current.max(RESCORE_SCORE_WEIGHT * score).clamp(0.0, 1.0);
        out.insert(key.clone(), new);
    }
    out
}

/// Persist the re-scored importances (R4): re-store each raised item via
/// [`RedbStore::store_item`] — which serialises the `MemoryItem` verbatim,
/// so `metadata.timestamp` (the item's age, and with it its decay and
/// query-time ranking) is preserved. Write errors fail loudly (`?`), never
/// silently; items written before a failure stay written.
///
/// Counts per-stage so a silent zero is visible.
/// redb `Error` is large but infrequently constructed, matching the
/// surrounding store-call-site convention in this file.
fn persist_rescored(
    store: &RedbStore,
    resolved: &mut HashMap<String, MemoryItem>,
    rescored: HashMap<String, f32>,
    report: &mut ConsolidationReport,
) -> Result<()> {
    for (key, new_importance) in rescored {
        let Some(item) = resolved.get(&key) else {
            continue;
        };
        if new_importance > item.metadata.importance {
            let mut updated = item.clone();
            updated.metadata.importance = new_importance;
            // metadata.timestamp is deliberately untouched (R4).
            // DEF-032e: CAS on that snapshot timestamp; a stale snapshot skips the rewrite.
            let written = tokio::task::block_in_place(|| {
                store.store_item_if_timestamp(&updated, item.metadata.timestamp)
            })?;
            if !written {
                tracing::warn!(key = %key, "consolidation: stale snapshot — rescore skipped");
                report.skipped_stale_snapshot += 1;
                continue;
            }
            resolved.insert(key, updated);
            report.memories_rescored += 1;
        }
    }
    Ok(())
}
