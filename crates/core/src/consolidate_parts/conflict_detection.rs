/// Step 2: conflict detection and Layer 3 LLM validation (extracted from `consolidate` so the
/// caller stays under the 450-line limit).
async fn detect_and_validate_conflicts(
    resolved: &HashMap<String, MemoryItem>,
    ambiguous_conflict_pairs: Vec<(MemoryItem, MemoryItem)>,
    #[cfg(feature = "llm")] enhancer: Option<&dyn crate::llm::validator::ConsolidationEnhancer>,
    store: &RedbStore,
    report: &mut ConsolidationReport,
) -> Result<()> {
    // Use the corpus snapshot from earlier (no re-scan needed).
    let mut topics_to_items: HashMap<String, Vec<MemoryItem>> = HashMap::new();
    for item in resolved.values() {
        // spec-39 R1: telemetry is not a conflict-scan pair candidate either.
        if crate::telemetry::is_telemetry_key(&item.key) {
            report.pair_lanes_skipped_telemetry += 1;
            continue;
        }
        topics_to_items
            .entry(item.metadata.topic.clone())
            .or_default()
            .push(item.clone());
    }

    let detector = ConflictDetector;
    // Also collect lexical conflict candidate pairs for LLM validation.
    let mut lexical_conflict_candidates: Vec<(MemoryItem, MemoryItem)> = Vec::new();
    for items in topics_to_items.values() {
        let scan = detector.scan(items);
        report.conflicts_detected += scan.pairs.len();
        report.conflict_candidates_evaluated += scan.pairs.len();
        report.conflict_candidates_capped |= scan.capped;
        // Build candidate (MemoryItem, MemoryItem) pairs for potential LLM validation.
        for (key_a, key_b) in &scan.pairs {
            if let (Some(a), Some(b)) = (
                items.iter().find(|x| &x.key == key_a),
                items.iter().find(|x| &x.key == key_b),
            ) {
                lexical_conflict_candidates.push((a.clone(), b.clone()));
            }
        }
    }

    // Merge lexical candidates with ambiguous cosine-similarity pairs for
    // LLM validation, deduplicating by (key_a, key_b) pair.
    let mut all_llm_candidates: Vec<(MemoryItem, MemoryItem)> = lexical_conflict_candidates;
    for pair in ambiguous_conflict_pairs {
        let already = all_llm_candidates
            .iter()
            .any(|(a, b)| a.key == pair.0.key && b.key == pair.1.key);
        if !already {
            all_llm_candidates.push(pair);
        }
    }

    // Layer 3: optional LLM validation.
    #[cfg(feature = "llm")]
    {
        // Build an items snapshot from the LLM candidate pairs so apply_plans
        // can look up content without additional store I/O.
        let items_snapshot: HashMap<String, MemoryItem> = all_llm_candidates
            .iter()
            .flat_map(|(a, b)| [(a.key.clone(), a.clone()), (b.key.clone(), b.clone())])
            .collect();

        if let Some(enh) = enhancer {
            let t_validate = std::time::Instant::now();
            let outcome = enh.validate_conflicts(&all_llm_candidates).await;
            record_step(report, "validate", t_validate);
            report.conflicts_false_positive = outcome.false_positives;
            report.conflicts_validated = outcome.verdicts();
            report.validation_pairs_sent = outcome.pairs_sent;
            report.validation_call_failures = outcome.call_failures;
            report.validation_unparseable = outcome.unparseable;
            report.llm_calls_made = enh.calls_made();

            // Register C22: a candidate set the validator was asked to
            // judge, from which NOT ONE verdict came back, is a failure —
            // not a quiet night. Before this, the same state reported
            // `conflicts_validated=0` with HTTP 200 and cron exit 0.
            //
            // Deliberately NOT triggered by an empty candidate set: a
            // corpus with nothing to validate is a legitimate zero, and
            // that case is visible as `validation_pairs_sent = 0`.
            if outcome.is_total_failure() {
                return Err(crate::error::Error::ValidationFailed {
                    pairs_sent: outcome.pairs_sent,
                    detail: outcome.detail(),
                });
            }

            let plans = outcome.plans;

            // Step 2c: Apply auto-resolvable plans (sequential — single-writer).
            let t_synthesis = std::time::Instant::now();
            let apply_result = apply_plans(store, &plans, Some(enh), &items_snapshot).await;
            record_step(report, "synthesis", t_synthesis);
            report.plans_merged = apply_result.merged;
            report.plans_archived = apply_result.archived;
            report.plans_tagged = apply_result.tagged_conflict;
            report.plans_unrecognized = apply_result.unrecognized;
            report.plans_not_auto_applicable = apply_result.not_auto_applicable;
            report.plans_merge_synthesis_failed = apply_result.merge_synthesis_failed;
            report.write_failures += apply_result.write_failures;
            report.skipped_stale_snapshot += apply_result.skipped_stale_snapshot;
            report.synthesis_merge_guarded += apply_result.synthesis_merge_guarded;
            // `.extend`, not `=`: Layer 1/2 duplicate merges (register
            // C71) already pushed their own winner keys into
            // `report.merged_keys` earlier in this function, and an `=`
            // here would silently discard them.
            report.merged_keys.extend(apply_result.merged_keys);
            report.stale_tag_keys.extend(apply_result.stale_tag_keys);

            // Step 2c-bis: withholds inbox (register C38). Every plan the
            // allowlist REFUSED (destructive one-sided actions, or the
            // model itself said `auto_resolvable: false`) is persisted as
            // a review item under the `amem-hold` topic, tagged
            // `#conflict-hold`, so a human can find, review and act on it
            // with the normal retrieval surface — instead of the old
            // state where the decision was only a counter. Idempotent:
            // the key is derived from the pair, so a re-run overwrites
            // the same hold record rather than duplicating it.
            for plan in &plans {
                let action = match normalize_action(&plan.recommended_action) {
                    Some(a) => a,
                    None => continue, // unrecognized → counted, not actionable
                };
                if plan.auto_resolvable && AUTO_APPLICABLE_ACTIONS.contains(&action) {
                    continue; // applied (or counted in the merge path)
                }
                let hold_key = format!(
                    "{HOLD_TOPIC}/{}",
                    fnv1a_hex(&order_independent_pair_key(&plan.key_a, &plan.key_b))
                );
                let content = format!(
                    "WITHHELD CONFLICT PLAN — human review required.\n\n\
                     pair: {} || {}\n\
                     action: {} (model auto_resolvable={})\n\
                     is_real_conflict: {}  type: {}  confidence: {:.2}\n\
                     explanation: {}\n\
                     resolution_options: {}\n\n\
                     Act by applying the action manually (archive_item / merge), \
                     or discard this item once handled.",
                    plan.key_a,
                    plan.key_b,
                    action,
                    plan.auto_resolvable,
                    plan.is_real_conflict,
                    plan.conflict_type,
                    plan.confidence,
                    plan.explanation,
                    plan.resolution_options
                        .iter()
                        .map(|o| format!("{} ({})", o.action, o.reasoning))
                        .collect::<Vec<_>>()
                        .join("; "),
                );
                let item = MemoryItem {
                    key: hold_key.clone(),
                    content,
                    metadata: Metadata {
                        topic: HOLD_TOPIC.to_string(),
                        related_topics: vec![],
                        // spec-02 R5: the `type:` tag keeps hold items
                        // out of C36's `missing_type` count, and BOTH
                        // `pair:` keys make the hold findable from
                        // either side of the conflict.
                        tags: vec![
                            "conflict-hold".to_string(),
                            "type:review".to_string(),
                            format!("pair:{}", plan.key_a),
                            format!("pair:{}", plan.key_b),
                        ],
                        scope: MemoryScope::Topic(HOLD_TOPIC.to_string()),
                        timestamp: Utc::now(),
                        importance: 0.7,
                    },
                };
                // Register C67: this used to be
                // `if store.store_item(&item).is_ok() { plans_held_inbox += 1 }`
                // — a failed write moved NO counter, which is the exact
                // defect opus found while writing spec-07 and which this
                // very counter was cited as a model of "nothing silently
                // dropped". It is now counted like everything else.
                // `map_err` renders the error as a `String` so the
                // failure can be counted per-call instead of propagating.
                match tokio::task::block_in_place(|| {
                    store.store_item(&item).map_err(|e| e.to_string())
                }) {
                    Ok(()) => report.plans_held_inbox += 1,
                    Err(e) => {
                        report.write_failures += 1;
                        tracing::warn!(
                            key = %item.key, reason = %e,
                            "withheld-plan inbox write failed — the plan is \
                             neither applied nor reviewable"
                        );
                    }
                }
            }

            report.conflict_plans = plans;
        }
    }
    Ok(())
}
