impl AgentMemory {

    /// spec-31: shortest path between two entities, bounded by hops and by work.
    #[cfg(feature = "entity-graph")]
    pub async fn entity_graph_path(
        &self,
        from: &str,
        to: &str,
        max_hops: u8,
        max_visited: usize,
    ) -> Result<crate::entity_graph_nav::PathView> {
        let (from, to) = (from.to_string(), to.to_string());
        let snap = self.entity_snapshot();
        tokio::task::block_in_place(|| {
            Ok(crate::entity_graph_nav::shortest_path(
                &from,
                &to,
                snap.entities(),
                snap.relations(),
                max_hops,
                max_visited,
            ))
        })
    }

    /// spec-31: the topics present in the graph, derived from the item keys each entity carries.
    #[cfg(feature = "entity-graph")]
    pub async fn entity_graph_topics(&self) -> Result<Vec<crate::entity_graph_nav::TopicEntry>> {
        let snap = self.entity_snapshot();
        tokio::task::block_in_place(|| Ok(crate::entity_graph_nav::topics(snap.corpus_entities())))
    }

    /// OPS-022 (DEF-004): the graph's size and the corpus coverage, knowledge vs telemetry.
    #[cfg(feature = "entity-graph")]
    pub async fn graph_stats(&self) -> Result<crate::entity_graph_nav::GraphStats> {
        use std::collections::HashSet;
        let snap = self.entity_snapshot();
        let entities = snap.entities();
        let relations = snap.relations();
        let mut covered: HashSet<String> = HashSet::new();
        let mut with_items = 0usize;
        for e in entities {
            if !e.items.is_empty() {
                with_items += 1;
            }
            for it in &e.items {
                covered.insert(it.clone());
            }
        }
        let all_keys = tokio::task::block_in_place(|| self.store.list_all_keys())?;
        let (knowledge, telemetry, covered_knowledge) =
            crate::entity_graph_nav::coverage_split(&all_keys, &covered);
        let knowledge_coverage = if knowledge > 0 {
            covered_knowledge as f64 / knowledge as f64
        } else {
            0.0
        };
        Ok(crate::entity_graph_nav::GraphStats {
            entities: entities.len(),
            relations: relations.len(),
            entities_with_items: with_items,
            items_covered: covered.len(),
            live_items: all_keys.len(),
            knowledge_items: knowledge,
            telemetry_items: telemetry,
            covered_knowledge_items: covered_knowledge,
            knowledge_coverage,
        })
    }

    /// spec-33 (F4): `path -> sha256` for one repo's stored facts — what the client diffs against.
    /// spec-33 (F4): `path -> sha256` for one repo's stored facts, plus the OLDEST extractor version among
    /// those facts (DEF-022): a client whose extractor differs from that re-parses every file, because a
    /// parser change does not change the bytes the sha256 is computed over.
    #[cfg(feature = "code-index")]
    pub async fn code_files_index(
        &self,
        repo: &str,
    ) -> Result<(std::collections::BTreeMap<String, String>, u32)> {
        let repo = repo.to_string();
        tokio::task::block_in_place(|| {
            use crate::store::code_graph::CodeGraphStore as _;
            let states = self.code.code_files_for_repo(&repo)?;
            let oldest = states
                .values()
                .map(|s| s.extractor)
                .min()
                .unwrap_or(crate::code_index::EXTRACTOR_VERSION);
            let map = states
                .into_iter()
                .map(|(path, st)| (path, st.sha256))
                .collect();
            Ok((map, oldest))
        })
    }

    /// Remove every code row one repo owns and reload the snapshot (repair path for lost ownership).
    #[cfg(feature = "code-index")]
    pub async fn code_purge(&self, repo: &str) -> Result<usize> {
        let repo = repo.to_string();
        let n = tokio::task::block_in_place(|| {
            use crate::store::code_graph::CodeGraphStore as _;
            self.code.purge_code_repo(&repo)
        })?;
        let _ = self.reload_entity_graph();
        Ok(n)
    }

    /// spec-33 (F4): apply a client's facts and swap the in-memory graph so the next read sees them.
    #[cfg(feature = "code-index")]
    pub async fn code_index_apply(
        &self,
        repo: &str,
        updates: Vec<crate::code_index::FileFactsUpdate>,
        deleted: Vec<String>,
        digest: Option<&str>,
    ) -> Result<crate::code_index::IndexReport> {
        let repo = repo.to_string();
        let report = tokio::task::block_in_place(|| {
            // F07d (Opus full-codebase review 2026-12-16): two concurrent POSTs for one repo each
            // computed their delta against the same stale state. Code applies are serialized (the
            // work is sync inside block_in_place, so a process-wide std Mutex is enough).
            static CODE_APPLY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let _guard = CODE_APPLY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            crate::code_index::apply_file_facts_digest(
                self.code.as_ref(),
                &repo,
                &updates,
                &deleted,
                digest,
            )
        })?;
        // Nothing written (same tree, same extractor) means the snapshot and the mentions bridge are
        // already right: a warm run that reloaded 13k entities twice and rebuilt the bridge cost ~350 ms
        // of the 455 ms a no-op POST took (measured 2026-12-16).
        if report.skipped_write {
            return Ok(report);
        }
        // The graph changed: reload so the readers (including navigation) answer from the new snapshot.
        let _ = self.reload_entity_graph();
        // NEED-010: rebuild the `mentions` bridge from the fresh snapshot (corpus entity <-> code symbol).
        {
            let snap = self.entity_snapshot();
            let code_symbols: Vec<crate::entity_graph::EntityRecord> = snap
                .entities()
                .iter()
                .filter(|e| e.entity_type == "CODE_SYMBOL")
                .cloned()
                .collect();
            let edges = crate::code_index::mentions_for(snap.corpus_entities(), &code_symbols);
            self.store.replace_mentions(&edges)?;
            let _ = self.reload_entity_graph();
        }
        Ok(report)
    }

    /// spec-24: the graph-RAG retrieval lane. Walks the `.items` field every
    /// entity already carries (see `crate::graph_retrieval`'s module doc) to
    /// return ITEMS, not just entity descriptions — the missing edge that
    /// kept the graph structurally outside ranking (`graph_context.rs`'s own
    /// module doc). This is a pure ADDITION: it never touches `search.rs` or
    /// any BM25/vector query, so a caller's base retrieval is unaffected
    /// whether or not this method is ever invoked (R2).
    ///
    /// spec-26: kept at its original signature, delegating to
    /// [`Self::graph_lane_retrieve_with`] with `hops = 1` — today's
    /// behaviour, byte for byte.
    #[cfg(feature = "entity-graph")]
    pub async fn graph_lane_retrieve(
        &self,
        query: &str,
        k: usize,
    ) -> Result<Vec<crate::graph_retrieval::GraphLaneRetrieved>> {
        let outcome = self
            .graph_lane_retrieve_with(
                query,
                k,
                crate::graph_retrieval::LaneConfig {
                    hops: 1,
                    ..crate::graph_retrieval::LaneConfig::default()
                },
            )
            .await?;
        Ok(outcome.items)
    }

    /// spec-26: the hop-bounded graph-RAG retrieval lane, with the traversal
    /// stats ([`crate::graph_retrieval::LaneStats`]) a caller needs to know
    /// what was capped. Same store -> items -> rank -> truncate flow as
    /// [`Self::graph_lane_retrieve`], over
    /// [`crate::graph_retrieval::graph_lane_items_with`] instead of the
    /// fixed one-hop [`crate::graph_retrieval::graph_lane_items`].
    ///
    /// Fail-open, matching [`entity_graph_context`][Self::entity_graph_context]'s
    /// precedent: an empty/unloaded graph, a query matching no entity, or an
    /// entity whose `.items` no longer resolve (archived/evicted keys are
    /// silently skipped, never surfaced as an error) all return
    /// `Ok(GraphLaneOutcome { items: vec![], .. })` rather than an error —
    /// "the graph found nothing here" is data, not a failure. An
    /// out-of-range `hops` is the one input this method DOES reject, as
    /// `Error::InvalidConfig` (mapped to HTTP 400 by the route).
    #[cfg(feature = "entity-graph")]
    pub async fn graph_lane_retrieve_with(
        &self,
        query: &str,
        k: usize,
        lane: crate::graph_retrieval::LaneConfig,
    ) -> Result<GraphLaneOutcome> {
        let query = query.to_string();
        let snap = self.entity_snapshot();
        tokio::task::block_in_place(|| {
            let (entities, relations) = (snap.corpus_entities(), snap.corpus_relations());
            let toks: Vec<&crate::entity_reader::EntityTokens> =
                snap.corpus_tokens().iter().collect();
            let (candidates, mut stats, matched_relations) =
                crate::graph_retrieval::graph_lane_run_indexed_with(
                    &query,
                    entities,
                    relations,
                    &toks,
                    crate::graph_retrieval::PrebuiltIndex {
                        adj: Some(snap.corpus_adjacency()),
                        by_key: Some(snap.corpus_by_key()),
                    },
                    crate::entity_reader::ReaderConfig::default(),
                    lane,
                )
                .map_err(|e| crate::error::Error::InvalidConfig(e.to_string()))?;

            let mut retrieved = Vec::with_capacity(candidates.len());
            for c in candidates {
                // An entity's `.items` can name a key that has since been
                // archived or evicted; that candidate is skipped, never an
                // error (see this method's fail-open contract above).
                if let Some(item) = self.store.get_item(&c.key)? {
                    retrieved.push(crate::graph_retrieval::GraphLaneRetrieved {
                        item,
                        matched_entities: c.matched_entities,
                        entity_count: c.entity_count,
                        hop: c.hop,
                        seed_count: c.seed_count,
                        path: c.path,
                        via_relations: c.via_relations,
                        relation_count: c.relation_count,
                    });
                }
            }

            // spec-27 R3: a matched relation none of whose items resolves is
            // dropped and counted — "the graph knows it but cannot prove it".
            let mut relations = Vec::with_capacity(matched_relations.len());
            for m in matched_relations {
                let mut live = false;
                for key in &m.evidence_items {
                    if self.store.get_item(key)?.is_some() {
                        live = true;
                        break;
                    }
                }
                if live {
                    relations.push(m);
                } else {
                    stats.relations.no_live_evidence += 1;
                }
            }

            let mut ranked = crate::graph_retrieval::rank_retrieved(retrieved);
            ranked.truncate(k);
            Ok(GraphLaneOutcome {
                items: ranked,
                stats,
                relations,
            })
        })
    }

    /// Read-only census of the `ARCHIVE` table (register C77).
    ///
    /// Exposed because the numbers it reports were previously **unobtainable**:
    /// `ArchiveEnvelope` is private and no method surfaced its timestamp, so
    /// nothing could say how many archived rows exist, how old they are, or how
    /// many keys sit in BOTH `ITEMS` and `ARCHIVE` — the precondition for C77's
    /// silent overwrite. spec-08's E0 requires exactly this census before any
    /// eviction work is considered safe, and an eviction decision made without it
    /// would be a claim about a population nobody has counted.
    ///
    /// Read-only by construction: it opens a read transaction and never writes.
    pub async fn archive_census(&self) -> Result<crate::store::ArchiveCensus> {
        tokio::task::block_in_place(|| self.store.archive_census())
    }

    /// spec-08 R8: read-only fetch of one archived body (without its
    /// `archived_at` timestamp — see [`crate::store::RedbStore::get_archived`]
    /// for the full envelope). Lets an operator read any body eviction has
    /// not yet reached, since spec-08 deliberately does not build a
    /// retrieval mode over `ARCHIVE` (see the spec's "Reach the archive —
    /// not built" note).
    pub async fn get_archived(&self, key: &str) -> Result<Option<MemoryItem>> {
        let key = key.to_string();
        tokio::task::block_in_place(|| Ok(self.store.get_archived(&key)?.map(|(item, _)| item)))
    }
}
