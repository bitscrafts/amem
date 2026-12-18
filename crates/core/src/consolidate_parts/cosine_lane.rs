// spec-39: the cosine pair lane, in its own include file so `part05.rs` stays under the 450-line
// rule. Telemetry rows are not pair candidates (R1); elapsed time is recorded as step `cosine` by
// the caller.

#[cfg(feature = "fastembed-onnx")]
fn cosine_duplicate_merge(
    resolved: &mut HashMap<String, MemoryItem>,
    embeddings_by_key: &HashMap<String, Option<Vec<f32>>>,
    opts: &ConsolidateOptions,
    store: &RedbStore,
    vector: &dyn VectorBackend,
    graph: Option<&crate::graph::ConceptGraph>,
    report: &mut ConsolidationReport,
) -> Result<(Vec<(MemoryItem, MemoryItem)>, usize)> {
    use std::collections::BTreeSet;

        

        // Group by topic (same approach as Layer 1).
        let mut topics_to_keys_l2: HashMap<String, Vec<String>> = HashMap::new();
        for (key, item) in resolved.iter() {
            // spec-39 R1: telemetry is not a pair candidate in the cosine lane either.
            if crate::telemetry::is_telemetry_key(key) {
                report.pair_lanes_skipped_telemetry += 1;
                continue;
            }
            topics_to_keys_l2
                .entry(item.metadata.topic.clone())
                .or_default()
                .push(key.clone());
        }

        // Track which keys have been merged away in this pass.
        let mut merged_away: BTreeSet<String> = BTreeSet::new();
        let mut ambiguous: Vec<(MemoryItem, MemoryItem)> = Vec::new();
        // Register C37: the cosine lane had no cap — pairwise cosine over a
        // growing store is O(n²) per scan and a ~355-pair candidate set once
        // starved the nightly pass (`llm_calls=301 vs candidates=26`). The
        // lexical lane has had MAX_CANDIDATES from the start; the cosine
        // lane now gets the same bound, with the overflow VISIBLE as
        // `conflict_candidates_overflow` instead of silent.
        let mut overflow: usize = 0;

        for keys_in_topic in topics_to_keys_l2.values() {
            let n = keys_in_topic.len();
            for i in 0..n {
                for j in (i + 1)..n {
                    let key_a = &keys_in_topic[i];
                    let key_b = &keys_in_topic[j];

                    // Skip if either was already merged away in this pass.
                    if merged_away.contains(key_a.as_str()) || merged_away.contains(key_b.as_str())
                    {
                        continue;
                    }

                    // Use precomputed embeddings (fetched once at the start).
                    let emb_a = match embeddings_by_key.get(key_a).and_then(|opt| opt.as_ref()) {
                        Some(e) => e,
                        None => continue,
                    };
                    let emb_b = match embeddings_by_key.get(key_b).and_then(|opt| opt.as_ref()) {
                        Some(e) => e,
                        None => continue,
                    };

                    if emb_a.len() != emb_b.len() {
                        continue;
                    }

                    let cos = cosine_similarity(emb_a, emb_b) as f64;

                    if cos >= opts.cosine_merge_threshold {
                        // Auto-merge (same logic as Layer 1).
                        let item_a = match resolved.get(key_a) {
                            Some(v) => v.clone(),
                            None => continue,
                        };
                        let item_b = match resolved.get(key_b) {
                            Some(v) => v.clone(),
                            None => continue,
                        };

                        // spec-07 R12: never merge a synthesis into its own
                        // source — that would union away its citations, or
                        // absorb/archive the source it rests on.
                        if crate::synthesis::is_citation_pair(&item_a, &item_b) {
                            report.synthesis_merge_guarded += 1;
                            continue;
                        }

                        // spec-03 (opus re-review #3): a pinned item must never
                        // LOSE a merge — `pinned` otherwise only guarded decay.
                        let (winner, loser) = if merge_winner_is_a(&item_a, &item_b) {
                            (item_a, item_b)
                        } else {
                            (item_b, item_a)
                        };
                        let loser_key = loser.key.clone();

                        let mut merged_related = winner.metadata.related_topics.clone();
                        merged_related.extend(loser.metadata.related_topics.iter().cloned());
                        merged_related.sort();
                        merged_related.dedup();

                        let mut merged_tags = winner.metadata.tags.clone();
                        merged_tags.extend(loser.metadata.tags.iter().cloned());
                        merged_tags.sort();
                        merged_tags.dedup();

                        let merged_scope =
                            more_permissive_scope(&winner.metadata.scope, &loser.metadata.scope);
                        let merged_timestamp =
                            winner.metadata.timestamp.max(loser.metadata.timestamp);
                        let merged_importance =
                            winner.metadata.importance.max(loser.metadata.importance);

                        let merged_metadata = Metadata {
                            topic: winner.metadata.topic.clone(),
                            related_topics: merged_related,
                            tags: merged_tags,
                            scope: merged_scope,
                            timestamp: merged_timestamp,
                            importance: merged_importance,
                        };
                        let merged_item = MemoryItem {
                            key: winner.key.clone(),
                            content: winner.content.clone(),
                            metadata: merged_metadata,
                        };

                        // DEF-032e CAS on the winner's snapshot timestamp; stale -> skip the merge.
                        let written = tokio::task::block_in_place(|| {
                            store.store_item_if_timestamp(&merged_item, winner.metadata.timestamp)
                        })?;
                        if !written {
                            tracing::warn!(key = %winner.key, "consolidation: stale snapshot — semantic merge skipped");
                            report.skipped_stale_snapshot += 1;
                            continue;
                        }
                        // spec-05 R6 / C44: drop the loser from the graph before
                        // it is archived (content still available here).
                        if let Some(g) = graph
                            && !crate::telemetry::is_telemetry_key(&loser_key)
                        {
                            g.remove_item(&loser.content, &loser.metadata.tags);
                        }
                        tokio::task::block_in_place(|| store.archive_item(&loser_key))?;
                        vector.remove(&loser_key)?;

                        resolved.insert(winner.key.clone(), merged_item);
                        resolved.remove(&loser_key);
                        merged_away.insert(loser_key);

                        report.semantic_duplicates_merged += 1;
                        report.memories_archived += 1;
                        // Register C71: same fix as the Layer 1 lexical
                        // merge above — this `store_item` has no embedder
                        // either.
                        report.merged_keys.push(winner.key.clone());
                    } else if cos >= opts.cosine_llm_threshold {
                        // Ambiguous pair — queue for optional LLM validation,
                        // bounded by MAX_CANDIDATES like the lexical lane
                        // (register C37). Overflow is counted, never silent.
                        if ambiguous.len() < crate::conflict::MAX_CANDIDATES {
                            if let (Some(a), Some(b)) = (resolved.get(key_a), resolved.get(key_b)) {
                                ambiguous.push((a.clone(), b.clone()));
                            }
                        } else {
                            overflow += 1;
                        }
                    }
                }
            }
        }
    Ok((ambiguous, overflow))
}

/// Without the fastembed-onnx feature the stored embeddings this lane needs do not exist, so the
/// lane yields no candidates (same behaviour as before, kept so callers compile unchanged).
#[cfg(not(feature = "fastembed-onnx"))]
fn cosine_duplicate_merge(
    _resolved: &mut HashMap<String, MemoryItem>,
    _opts: &ConsolidateOptions,
    _store: &RedbStore,
    _vector: &dyn VectorBackend,
    _graph: Option<&crate::graph::ConceptGraph>,
    _report: &mut ConsolidationReport,
) -> Result<(Vec<(MemoryItem, MemoryItem)>, usize)> {
    Ok((Vec::new(), 0))
}
