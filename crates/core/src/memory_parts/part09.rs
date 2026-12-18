// ---------------------------------------------------------------------------
// MemoryService blanket impl for AgentMemory
// ---------------------------------------------------------------------------

/// [`AgentMemory`] is the canonical [`MemoryService`] implementation.
/// All method bodies delegate directly to the inherent methods above so
/// there is a single implementation to update as stages are completed.
#[async_trait::async_trait]
impl MemoryService for AgentMemory {
    #[cfg(feature = "code-index")]
    async fn code_files_index(
        &self,
        repo: &str,
    ) -> Result<(std::collections::BTreeMap<String, String>, u32)> {
        AgentMemory::code_files_index(self, repo).await
    }

    #[cfg(feature = "code-index")]
    async fn code_purge(&self, repo: &str) -> Result<usize> {
        AgentMemory::code_purge(self, repo).await
    }

    #[cfg(feature = "code-index")]
    async fn code_symbols(
        &self,
        query: &str,
        repo: Option<&str>,
        limit: usize,
    ) -> Result<crate::code_impact::SymbolSearch> {
        AgentMemory::code_symbols(self, query, repo, limit).await
    }

    #[cfg(feature = "code-index")]
    async fn code_callers(
        &self,
        symbol: &str,
        repo: Option<&str>,
        depth: u8,
        limit: usize,
    ) -> Result<Option<crate::code_impact::ImpactReport>> {
        AgentMemory::code_callers(self, symbol, repo, depth, limit).await
    }

    #[cfg(feature = "code-index")]
    async fn code_file_callers(
        &self,
        repo: &str,
        file: &str,
        depth: u8,
        limit: usize,
    ) -> Result<Option<crate::code_impact::ImpactReport>> {
        AgentMemory::code_file_callers(self, repo, file, depth, limit).await
    }

    #[cfg(feature = "code-index")]
    async fn code_index_apply(
        &self,
        repo: &str,
        updates: Vec<crate::code_index::FileFactsUpdate>,
        deleted: Vec<String>,
        digest: Option<&str>,
    ) -> Result<crate::code_index::IndexReport> {
        AgentMemory::code_index_apply(self, repo, updates, deleted, digest).await
    }

    async fn store_insight(&self, key: &str, content: &str, metadata: Metadata) -> Result<()> {
        AgentMemory::store_insight(self, key, content, metadata).await
    }

    async fn retrieve_for_topic(&self, topic: &str, limit: usize) -> Result<Vec<MemoryItem>> {
        AgentMemory::retrieve_for_topic(self, topic, limit).await
    }

    async fn retrieve_by_tag(&self, tag: &str, limit: usize) -> Result<Vec<MemoryItem>> {
        AgentMemory::retrieve_by_tag(self, tag, limit).await
    }

    async fn retrieve_semantic(
        &self,
        topic: Option<&str>,
        query: &str,
        k: usize,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        AgentMemory::retrieve_semantic(self, topic, query, k).await
    }

    async fn retrieve_related(
        &self,
        topic: &str,
        query: &str,
        k: usize,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        AgentMemory::retrieve_related(self, topic, query, k).await
    }

    async fn get_item(&self, key: &str) -> Result<Option<MemoryItem>> {
        AgentMemory::get_item(self, key).await
    }

    async fn archive_item(&self, key: &str) -> Result<()> {
        AgentMemory::archive_item(self, key).await
    }

    async fn consolidate(&self, opts: ConsolidateOptions) -> Result<ConsolidationReport> {
        AgentMemory::consolidate(self, opts).await
    }

    async fn catalog(&self, topic: &str) -> Result<Vec<CatalogEntry>> {
        AgentMemory::catalog(self, topic).await
    }

    async fn upsert_insight(&self, item: MemoryItem) -> Result<UpsertOutcome> {
        AgentMemory::upsert_insight(self, item).await
    }

    async fn usage_for(&self, key: &str) -> Result<Option<crate::types::UsageRecord>> {
        AgentMemory::usage_for(self, key).await
    }

    async fn search_with_type(
        &self,
        query: &str,
        topic: &str,
        k: usize,
        type_filter: Option<String>,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        AgentMemory::search_with_type(self, query, topic, k, type_filter).await
    }

    async fn retrieve_semantic_with(
        &self,
        topic: Option<&str>,
        query: &str,
        k: usize,
        include_telemetry: bool,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        AgentMemory::retrieve_semantic_with(self, topic, query, k, include_telemetry).await
    }

    async fn search_with_type_with(
        &self,
        query: &str,
        topic: &str,
        k: usize,
        type_filter: Option<String>,
        include_telemetry: bool,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        AgentMemory::search_with_type_with(self, query, topic, k, type_filter, include_telemetry)
            .await
    }

    fn index_phase(&self) -> IndexPhase {
        AgentMemory::index_phase(self)
    }

    fn store_redb_bytes(&self) -> u64 {
        self.store.file_len()
    }

    async fn compact_store(&self) -> std::result::Result<CompactOutcome, String> {
        let store = self.store.clone();
        match tokio::task::spawn_blocking(move || store.compact_file()).await {
            Ok(result) => result,
            Err(e) => Err(format!("compaction task failed: {e}")),
        }
    }

    async fn export_snapshot(
        &self,
        dst: &std::path::Path,
        batch_rows: usize,
    ) -> std::result::Result<crate::store::rebuild::ExportSummary, String> {
        let store = self.store.clone();
        let dst = dst.to_path_buf();
        match tokio::task::spawn_blocking(move || store.export_snapshot(&dst, batch_rows)).await {
            Ok(result) => result,
            Err(e) => Err(format!("export task failed: {e}")),
        }
    }

    async fn store_stats(&self) -> Result<StoreStats> {
        AgentMemory::store_stats(self).await
    }

    #[cfg(feature = "entity-graph")]
    async fn entity_graph_context(
        &self,
        query: &str,
        k: usize,
        topic: &str,
        mode: crate::entity_graph_nav::ScopeMode,
    ) -> Result<crate::entity_reader::GraphContext> {
        AgentMemory::entity_graph_context(self, query, k, topic, mode).await
    }

    #[cfg(feature = "entity-graph")]
    async fn graph_lane_retrieve(
        &self,
        query: &str,
        k: usize,
    ) -> Result<Vec<crate::graph_retrieval::GraphLaneRetrieved>> {
        AgentMemory::graph_lane_retrieve(self, query, k).await
    }

    #[cfg(feature = "entity-graph")]
    async fn entity_graph_scope_counts(
        &self,
        topic: &str,
        mode: crate::entity_graph_nav::ScopeMode,
    ) -> Result<(usize, usize)> {
        AgentMemory::entity_graph_scope_counts(self, topic, mode).await
    }

    #[cfg(feature = "entity-graph")]
    async fn entity_graph_node(
        &self,
        name: &str,
        depth: u8,
        limit: usize,
    ) -> Result<Option<crate::entity_graph_nav::NodeView>> {
        AgentMemory::entity_graph_node(self, name, depth, limit).await
    }

    #[cfg(feature = "entity-graph")]
    async fn entity_graph_path(
        &self,
        from: &str,
        to: &str,
        max_hops: u8,
        max_visited: usize,
    ) -> Result<crate::entity_graph_nav::PathView> {
        AgentMemory::entity_graph_path(self, from, to, max_hops, max_visited).await
    }

    #[cfg(feature = "entity-graph")]
    async fn entity_graph_topics(&self) -> Result<Vec<crate::entity_graph_nav::TopicEntry>> {
        AgentMemory::entity_graph_topics(self).await
    }

    #[cfg(feature = "code-index")]
    async fn export_code_snapshot(
        &self,
        dst: &std::path::Path,
        batch_rows: usize,
    ) -> std::result::Result<crate::store::rebuild::ExportSummary, String> {
        let code = std::sync::Arc::clone(&self.code);
        let dst = dst.to_path_buf();
        match tokio::task::spawn_blocking(move || code.export_snapshot(&dst, batch_rows)).await {
            Ok(result) => result,
            Err(e) => Err(format!("code export task failed: {e}")),
        }
    }

    #[cfg(feature = "entity-graph")]
    async fn graph_stats(&self) -> Result<crate::entity_graph_nav::GraphStats> {
        AgentMemory::graph_stats(self).await
    }

    #[cfg(feature = "entity-graph")]
    async fn graph_lane_retrieve_with(
        &self,
        query: &str,
        k: usize,
        lane: crate::graph_retrieval::LaneConfig,
    ) -> Result<GraphLaneOutcome> {
        AgentMemory::graph_lane_retrieve_with(self, query, k, lane).await
    }
}

#[cfg(all(feature = "code-index", feature = "entity-graph"))]
impl AgentMemory {
    /// NEED-021: search CODE_SYMBOL entities in the snapshot (pure `code_impact::symbol_search`).
    pub async fn code_symbols(
        &self,
        query: &str,
        repo: Option<&str>,
        limit: usize,
    ) -> Result<crate::code_impact::SymbolSearch> {
        let snap = self.entity_snapshot();
        Ok(tokio::task::block_in_place(|| {
            crate::code_impact::symbol_search(snap.entities(), query, repo, limit)
        }))
    }

    /// NEED-021: callers (direct + transitive `calls` edges) of a code symbol.
    pub async fn code_callers(
        &self,
        symbol: &str,
        repo: Option<&str>,
        depth: u8,
        limit: usize,
    ) -> Result<Option<crate::code_impact::ImpactReport>> {
        let snap = self.entity_snapshot();
        Ok(tokio::task::block_in_place(|| {
            crate::code_impact::impact(snap.entities(), snap.relations(), symbol, repo, depth, limit)
        }))
    }

    /// NEED-021: callers of every code symbol in one file (for the post-edit impact note).
    pub async fn code_file_callers(
        &self,
        repo: &str,
        file: &str,
        depth: u8,
        limit: usize,
    ) -> Result<Option<crate::code_impact::ImpactReport>> {
        let snap = self.entity_snapshot();
        Ok(tokio::task::block_in_place(|| {
            crate::code_impact::impact_by_file(
                snap.entities(),
                snap.relations(),
                repo,
                file,
                depth,
                limit,
            )
        }))
    }
}

#[cfg(test)]
mod usage_flush_tests {
    use super::{UsageDelta, merge_usage_deltas_back};

    /// O2 (Opus full-codebase review 2026-12-16): a failed flush must merge the taken deltas back
    /// into the pending map (summing counts, keeping the newest timestamp) so no usage is lost and a
    /// concurrent note that arrived while the flush was in flight is preserved.
    #[test]
    fn merge_back_sums_counts_and_keeps_the_newest_timestamp() {
        let deltas = std::sync::Mutex::new(std::collections::HashMap::new());
        {
            let mut g = deltas.lock().unwrap();
            g.insert(
                "k1".to_string(),
                UsageDelta {
                    surfaced: 1,
                    read: 0,
                    last: Some(200),
                },
            );
        }
        let mut taken = std::collections::HashMap::new();
        taken.insert(
            "k1".to_string(),
            UsageDelta {
                surfaced: 2,
                read: 3,
                last: Some(100),
            },
        );
        taken.insert(
            "k2".to_string(),
            UsageDelta {
                surfaced: 4,
                read: 0,
                last: Some(50),
            },
        );
        merge_usage_deltas_back(&deltas, taken);
        let g = deltas.lock().unwrap();
        let k1 = &g["k1"];
        assert_eq!(
            (k1.surfaced, k1.read),
            (3, 3),
            "counts sum with what arrived during the flush"
        );
        assert_eq!(k1.last, Some(200), "the newest timestamp wins");
        let k2 = &g["k2"];
        assert_eq!((k2.surfaced, k2.read, k2.last), (4, 0, Some(50)));
    }
}
