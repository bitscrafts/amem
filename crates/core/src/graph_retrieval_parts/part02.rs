/// Prebuilt indexes the snapshot holds (NEED-012, O4): the adjacency over corpus relations and the
/// normalised-name -> index map. Either may be `None` (callers with no snapshot build them lazily).
#[derive(Clone, Copy, Default)]
pub struct PrebuiltIndex<'a> {
    pub adj: Option<&'a Adjacency>,
    pub by_key: Option<&'a std::collections::HashMap<String, usize>>,
}

/// The indexed lane with the snapshot's prebuilt indexes: the lane body skips the per-request
/// rebuild over every relation and the per-request map of every entity. (The wrapper without
/// indexes had no caller and was removed by the dead-code audit, 2026-12-16.)
pub fn graph_lane_run_indexed_with(
    query: &str,
    entities: &[EntityRecord],
    relations: &[RelationRecord],
    tokens: &[&entity_reader::EntityTokens],
    prebuilt: PrebuiltIndex<'_>,
    reader_cfg: ReaderConfig,
    lane: LaneConfig,
) -> Result<(Vec<GraphLaneItem>, LaneStats, Vec<MatchedRelation>), LaneConfigError> {
    if !(1..=3).contains(&lane.hops) {
        return Err(LaneConfigError::HopsOutOfRange);
    }
    let ctx =
        entity_reader::context_for_query_indexed(query, entities, relations, tokens, reader_cfg);
    graph_lane_after_ctx(query, ctx, entities, relations, prebuilt, lane)
}

/// The lane body, after the seeds (`ctx`) have been selected.
fn graph_lane_after_ctx(
    query: &str,
    ctx: entity_reader::GraphContext,
    entities: &[EntityRecord],
    relations: &[RelationRecord],
    prebuilt: PrebuiltIndex<'_>,
    lane: LaneConfig,
) -> Result<(Vec<GraphLaneItem>, LaneStats, Vec<MatchedRelation>), LaneConfigError> {
    let by_key_idx = prebuilt.by_key;
    let prebuilt_adj = prebuilt.adj;
    // O4 (Opus full-codebase review 2026-12-16): the snapshot's normalised-name -> index map is
    // reused when available (no per-call BTreeMap of every entity, no 13k normalise calls). The
    // fallback builds the map only for callers that have no index (tests, examples).
    let fallback: Option<BTreeMap<String, &EntityRecord>> = if by_key_idx.is_none() {
        Some(entities.iter().map(|e| (graph_key(&e.name), e)).collect())
    } else {
        None
    };
    let entity_of = |key: &str| -> Option<&EntityRecord> {
        match by_key_idx {
            Some(idx) => idx.get(key).and_then(|i| entities.get(*i)),
            None => fallback.as_ref().and_then(|m| m.get(key).copied()),
        }
    };

    // Undirected adjacency: neighbour key -> summed evidence-item count
    // across every relation (in either direction, every description)
    // connecting the pair. `strength` is never read here (R6): it is
    // saturated (75.6% sit at 0.8-0.9) and carries almost no signal.
    // Reused from the snapshot when available (NEED-012); otherwise built here.
    let owned_adj;
    let adj: &Adjacency = match prebuilt_adj {
        Some(a) => a,
        None => {
            owned_adj = build_adjacency(entities, relations);
            &owned_adj
        }
    };

    let mut stats = LaneStats {
        seeds: ctx.entities.len(),
        hops: lane.hops,
        ..LaneStats::default()
    };

    let mut nodes: BTreeMap<String, NodeInfo> = BTreeMap::new();
    for c in &ctx.entities {
        let key = graph_key(&c.entity.name);
        nodes.entry(key.clone()).or_insert_with(|| NodeInfo {
            hop: 1,
            seeds: BTreeSet::from([key]),
            path: vec![c.entity.name.clone()],
        });
    }
    stats.entities_per_hop.push(nodes.len());

    let mut current_frontier: Vec<String> = nodes.keys().cloned().collect();

    for h in 2..=lane.hops {
        if current_frontier.is_empty() {
            stats.entities_per_hop.push(0);
            continue;
        }

        // Per-entity fan-out: each frontier entity follows at most
        // `per_entity_fanout` unvisited neighbours, chosen by (evidence
        // desc, neighbour item_degree asc, neighbour key asc).
        let mut candidate_edges: BTreeMap<String, Vec<(String, usize)>> = BTreeMap::new();
        for x in &current_frontier {
            let Some(neighbours) = adj.get(x) else {
                continue;
            };
            let mut unvisited: Vec<(String, usize)> = neighbours
                .iter()
                .filter(|(y, _)| !nodes.contains_key(*y))
                .map(|(y, e)| (y.clone(), *e))
                .collect();
            unvisited.sort_by(|(ya, ea), (yb, eb)| {
                eb.cmp(ea)
                    .then_with(|| {
                        let da = entity_of(ya).map(|e| e.item_degree).unwrap_or(u32::MAX);
                        let db = entity_of(yb).map(|e| e.item_degree).unwrap_or(u32::MAX);
                        da.cmp(&db)
                    })
                    .then_with(|| ya.cmp(yb))
            });
            let followed = unvisited.len().min(lane.per_entity_fanout);
            stats.fanout_capped += unvisited.len() - followed;
            for (y, evidence) in unvisited.into_iter().take(followed) {
                candidate_edges
                    .entry(y)
                    .or_default()
                    .push((x.clone(), evidence));
            }
        }

        // Frontier size: rank the union of followed neighbours the same
        // way, then keep at most `frontier_cap`.
        let mut ranked: Vec<(String, usize)> = candidate_edges
            .iter()
            .map(|(y, edges)| (y.clone(), edges.iter().map(|(_, e)| *e).sum::<usize>()))
            .collect();
        ranked.sort_by(|(ya, sa), (yb, sb)| {
            sb.cmp(sa)
                .then_with(|| {
                    let da = entity_of(ya).map(|e| e.item_degree).unwrap_or(u32::MAX);
                    let db = entity_of(yb).map(|e| e.item_degree).unwrap_or(u32::MAX);
                    da.cmp(&db)
                })
                .then_with(|| ya.cmp(yb))
        });
        let keep = ranked.len().min(lane.frontier_cap);
        stats.frontier_capped += ranked.len() - keep;

        let mut new_frontier: Vec<String> = Vec::with_capacity(keep);
        for (y, _score) in ranked.into_iter().take(keep) {
            let Some(y_entity) = entity_of(&y) else {
                continue;
            };
            let edges = &candidate_edges[&y];
            let mut seeds: BTreeSet<String> = BTreeSet::new();
            let mut best: Option<(Vec<String>, Vec<String>)> = None;
            for (x, _e) in edges {
                let Some(xinfo) = nodes.get(x) else { continue };
                seeds.extend(xinfo.seeds.iter().cloned());
                let mut candidate_path = xinfo.path.clone();
                candidate_path.push(y_entity.name.clone());
                best = smaller_path(best, candidate_path);
            }
            let Some((_, path)) = best else { continue };
            nodes.insert(
                y.clone(),
                NodeInfo {
                    hop: h,
                    seeds,
                    path,
                },
            );
            new_frontier.push(y);
        }
        stats.entities_per_hop.push(new_frontier.len());
        current_frontier = new_frontier;
    }

    // Hub items: an entity reached at hop >= 2 whose item_degree exceeds
    // `hub_item_limit` still bridged the next hop above, but contributes no
    // items here.
    struct ItemEntry {
        hop: u8,
        seeds: BTreeSet<String>,
        entity_key: String,
    }
    let mut item_entries: BTreeMap<String, Vec<ItemEntry>> = BTreeMap::new();
    for (ekey, info) in &nodes {
        let Some(entity) = entity_of(ekey) else {
            continue;
        };
        if info.hop >= 2 && entity.item_degree as usize > lane.hub_item_limit {
            stats.hub_items_skipped += entity.items.len();
            continue;
        }
        for item_key in &entity.items {
            item_entries
                .entry(item_key.clone())
                .or_default()
                .push(ItemEntry {
                    hop: info.hop,
                    seeds: info.seeds.clone(),
                    entity_key: ekey.clone(),
                });
        }
    }

    // spec-27: a matched relation is a path to the items it was extracted
    // from. Not called at all when off, so the output equals spec-26's.
    let mut matched_relations: Vec<MatchedRelation> = Vec::new();
    let mut via: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if lane.relation_targets {
        let (matched, rstats) = match_relations(query, relations, &lane);
        stats.relations = rstats;
        for m in &matched {
            let label = m.render();
            for item_key in &m.evidence_items {
                via.entry(item_key.clone()).or_default().push(label.clone());
            }
        }
        matched_relations = matched;
    }

    let mut hop1_items: Vec<GraphLaneItem> = Vec::new();
    let mut extra_items: Vec<GraphLaneItem> = Vec::new();

    for (key, entries) in &item_entries {
        let min_hop = entries.iter().map(|e| e.hop).min().unwrap_or(1);

        let mut matched_entities: Vec<String> = entries
            .iter()
            .filter(|e| e.hop == min_hop)
            .filter_map(|e| entity_of(&e.entity_key).map(|ent| ent.name.clone()))
            .collect();
        matched_entities.sort();
        matched_entities.dedup();
        let entity_count = matched_entities.len();

        let mut seeds: BTreeSet<String> = BTreeSet::new();
        for e in entries {
            seeds.extend(e.seeds.iter().cloned());
        }
        let seed_count = seeds.len();

        let mut best: Option<(Vec<String>, Vec<String>)> = None;
        for e in entries.iter().filter(|e| e.hop == min_hop) {
            if let Some(info) = nodes.get(&e.entity_key) {
                best = smaller_path(best, info.path.clone());
            }
        }
        let path = best.map(|(_, p)| p).unwrap_or_default();

        let via_relations = via.remove(key).unwrap_or_default();
        let item = GraphLaneItem {
            key: key.clone(),
            matched_entities,
            entity_count,
            hop: min_hop,
            seed_count,
            path,
            relation_count: via_relations.len(),
            via_relations,
        };
        if min_hop == 1 {
            hop1_items.push(item);
        } else {
            extra_items.push(item);
        }
    }

    // Relation-only items: cited by a matched relation, reached by no entity.
    // Hop 1, never capped (like every hop-1 candidate).
    for (key, via_relations) in via {
        hop1_items.push(GraphLaneItem {
            key,
            matched_entities: Vec::new(),
            entity_count: 0,
            hop: 1,
            seed_count: 0,
            path: Vec::new(),
            relation_count: via_relations.len(),
            via_relations,
        });
    }

    let rank_key = |a: &GraphLaneItem, b: &GraphLaneItem| {
        (b.seed_count + b.relation_count)
            .cmp(&(a.seed_count + a.relation_count))
            .then_with(|| a.hop.cmp(&b.hop))
            .then_with(|| b.entity_count.cmp(&a.entity_count))
            .then_with(|| a.key.cmp(&b.key))
    };

    // Extra candidates (hop >= 2): capped at `max_extra_candidates`, in
    // ranking order. Hop-1 candidates are never capped (R5, preserves R2).
    extra_items.sort_by(rank_key);
    let keep_extra = extra_items.len().min(lane.max_extra_candidates);
    stats.candidates_capped = extra_items.len() - keep_extra;
    extra_items.truncate(keep_extra);

    let mut out: Vec<GraphLaneItem> = hop1_items;
    out.extend(extra_items);
    out.sort_by(rank_key);
    stats.candidates_total = out.len();

    Ok((out, stats, matched_relations))
}

/// A graph-lane candidate that survived the store lookup (the item still
/// exists — see `AgentMemory::graph_lane_retrieve`'s fail-open contract for
/// archived/evicted keys), with its final store-backed rank inputs attached.
#[derive(Debug, Clone)]
pub struct GraphLaneRetrieved {
    pub item: MemoryItem,
    pub matched_entities: Vec<String>,
    pub entity_count: usize,
    pub hop: u8,
    pub seed_count: usize,
    pub path: Vec<String>,
    /// spec-27: see [`GraphLaneItem::via_relations`].
    pub via_relations: Vec<String>,
    /// spec-27: `via_relations.len()`.
    pub relation_count: usize,
}

/// The final rank: more distinct seeds first (the "connects X to Y"
/// signal), then a smaller hop, then more matched entities at that hop,
/// then higher importance, then more recent, then key for determinism —
/// spec-26 R4. At `hops = 1`, `seed_count == entity_count` and every
/// `hop == 1`, so this reduces to spec-24's original order. spec-27: the
/// first key is `seed_count + relation_count`; with relations off
/// `relation_count == 0` and nothing changes.
pub fn rank_retrieved(mut items: Vec<GraphLaneRetrieved>) -> Vec<GraphLaneRetrieved> {
    items.sort_by(|a, b| {
        (b.seed_count + b.relation_count)
            .cmp(&(a.seed_count + a.relation_count))
            .then_with(|| a.hop.cmp(&b.hop))
            .then_with(|| b.entity_count.cmp(&a.entity_count))
            .then_with(|| {
                b.item
                    .metadata
                    .importance
                    .partial_cmp(&a.item.metadata.importance)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| b.item.metadata.timestamp.cmp(&a.item.metadata.timestamp))
            .then_with(|| a.item.key.cmp(&b.item.key))
    });
    items
}
