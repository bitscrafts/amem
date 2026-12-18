/// Step 1: duplicate merge on lexical concept Jaccard (extracted from `consolidate` so the
/// caller stays under the 450-line limit).
fn lexical_duplicate_merge(
    resolved: &mut HashMap<String, MemoryItem>,
    concepts_by_key: &HashMap<String, HashSet<String>>,
    opts: &ConsolidateOptions,
    store: &RedbStore,
    vector: &dyn VectorBackend,
    graph: Option<&crate::graph::ConceptGraph>,
    report: &mut ConsolidationReport,
) -> Result<()> {
    // Group keys by topic — duplicates are most likely within the same topic.
    let mut topics_to_keys: HashMap<String, Vec<String>> = HashMap::new();
    for (key, item) in resolved.iter() {
        // spec-39 R1: telemetry rows (`workspace/activity/*`) are not pair candidates — the lane
        // scanned ~799 M telemetry pairs a night while the telemetry guard only spared them as
        // loser. Counted, never silent.
        if crate::telemetry::is_telemetry_key(key) {
            report.pair_lanes_skipped_telemetry += 1;
            continue;
        }
        topics_to_keys
            .entry(item.metadata.topic.clone())
            .or_default()
            .push(key.clone());
    }

    // Iterate over each topic's items and check all unordered pairs.
    for keys_in_topic in topics_to_keys.values() {
        // Collect indices of keys that haven't been merged away yet.
        let mut active_keys: Vec<&str> = keys_in_topic.iter().map(|k| k.as_str()).collect();
        let mut i = 0;
        while i < active_keys.len() {
            let mut j = i + 1;
            while j < active_keys.len() {
                let key_a = active_keys[i];
                let key_b = active_keys[j];

                // Both must still be live (not merged away in this loop).
                let item_a = match resolved.get(key_a) {
                    Some(v) => v,
                    None => {
                        j += 1;
                        continue;
                    }
                };
                let item_b = match resolved.get(key_b) {
                    Some(v) => v,
                    None => {
                        j += 1;
                        continue;
                    }
                };

                // Use precomputed concepts (extracted once per item above).
                let concepts_a = match concepts_by_key.get(key_a) {
                    Some(c) => c,
                    None => {
                        j += 1;
                        continue;
                    }
                };
                let concepts_b = match concepts_by_key.get(key_b) {
                    Some(c) => c,
                    None => {
                        j += 1;
                        continue;
                    }
                };

                let intersection_size = concepts_a.intersection(concepts_b).count();
                let union_size = concepts_a.union(concepts_b).count();
                let jaccard = if union_size == 0 {
                    0.0_f64
                } else {
                    intersection_size as f64 / union_size as f64
                };

                if jaccard >= opts.merge_similarity_threshold
                    && !crate::synthesis::is_citation_pair(item_a, item_b)
                {
                    // Merge: winner is the higher-importance item.
                    let (winner_key, loser_key) =
                        if item_a.metadata.importance >= item_b.metadata.importance {
                            (key_a.to_string(), key_b.to_string())
                        } else {
                            (key_b.to_string(), key_a.to_string())
                        };

                    // Build the merged item before borrowing resolved again.
                    let winner = resolved[&winner_key].clone();
                    let loser = resolved[&loser_key].clone();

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

                    // Persist the merged winner record (overwrites existing) — DEF-032e:
                    // compare-and-swap on the winner's snapshot timestamp, so a concurrent
                    // store_insight since the snapshot is never overwritten. Stale -> skip the
                    // whole merge (nothing archived, loser stays live, caller retries next pass).
                    let written = tokio::task::block_in_place(|| {
                        store.store_item_if_timestamp(&merged_item, winner.metadata.timestamp)
                    })?;
                    if !written {
                        tracing::warn!(
                            key = %winner.key,
                            "consolidation: stale snapshot — lexical merge skipped (live item changed since snapshot)"
                        );
                        report.skipped_stale_snapshot += 1;
                        continue;
                    }

                    // spec-05 R6 / C44: the loser leaves the store, so it
                    // must leave the graph too. Its content is still in
                    // `loser_item` here (archiving takes only a key).
                    if let Some(g) = graph
                        && !crate::telemetry::is_telemetry_key(&loser_key)
                    {
                        g.remove_item(&loser.content, &loser.metadata.tags);
                    }
                    // Soft-delete the loser.
                    tokio::task::block_in_place(|| store.archive_item(&loser_key))?;

                    // Remove loser from vector index.
                    vector.remove(&loser_key)?;

                    // Update resolved map.
                    resolved.insert(winner.key.clone(), merged_item);
                    resolved.remove(&loser_key);

                    report.duplicates_merged += 1;
                    report.memories_archived += 1;
                    // Register C71: `store_item` above has no embedder,
                    // so the winner's fulltext/vector/graph state still
                    // reflects its PRE-merge content and tags — same
                    // class as the C68 LLM-merge bug. Reuse
                    // `merged_keys`: `AgentMemory::consolidate` already
                    // re-indexes every key in it via `store_insight`.
                    report.merged_keys.push(winner.key.clone());

                    // Remove loser from active_keys for this topic.
                    active_keys.retain(|k| *k != loser_key.as_str());
                    // Do not advance j — next element slid into current j position.
                } else {
                    // spec-07 R12: a pair that cleared the similarity gate but
                    // was skipped only because it is a synthesis/source
                    // citation pair is counted distinctly from an ordinary
                    // below-threshold pair, so the guard is visible.
                    if jaccard >= opts.merge_similarity_threshold {
                        report.synthesis_merge_guarded += 1;
                    }
                    j += 1;
                }
            }
            i += 1;
        }
    }
    Ok(())
}
