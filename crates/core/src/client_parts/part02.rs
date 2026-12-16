// ── MemoryService impl ────────────────────────────────────────────────────────

/// [`AgentMemoryClient`] implements [`crate::memory::MemoryService`] so that
/// `agent-memory-mcp` can hold `Arc<dyn MemoryService>` and switch between a
/// local `AgentMemory` (direct redb access) and this remote client (REST proxy)
/// purely by wiring the constructor — without changing any tool handler code.
///
/// **Proxy mode** is activated in `agent-memory-mcp` when the
/// `AGENT_MEMORY_REST_URL` environment variable is set at startup.  Every MCP
/// tool invocation then forwards to the REST service, so both services share
/// one redb database and all writes are visible to REST searches and to the
/// nightly consolidation cron.
#[async_trait::async_trait]
impl crate::memory::MemoryService for AgentMemoryClient {
    async fn store_insight(&self, key: &str, content: &str, metadata: Metadata) -> Result<()> {
        AgentMemoryClient::store_insight(self, key, content, metadata).await
    }

    async fn retrieve_for_topic(&self, topic: &str, limit: usize) -> Result<Vec<MemoryItem>> {
        AgentMemoryClient::retrieve_for_topic(self, topic, limit).await
    }

    async fn retrieve_by_tag(&self, tag: &str, limit: usize) -> Result<Vec<MemoryItem>> {
        // The client's `retrieve_by_tag` requires a `topic` to build the URL.
        // When called through the `MemoryService` trait, no topic is provided,
        // so we use "global" as the scope anchor — the server's tag route
        // already includes all `Global`-scoped items in its result regardless
        // of the topic path segment; this is a known limitation of the proxy
        // path documented in the `retrieve_by_tag` client method below.
        //
        // NOTE: limitation — only items whose `metadata.topic == "global"` or
        // whose scope is `Global` are guaranteed to appear here when using the
        // trait path.  Callers that need topic-scoped tag retrieval should use
        // `AgentMemoryClient::retrieve_by_tag(topic, tag)` directly.
        let items = AgentMemoryClient::retrieve_by_tag(self, "global", tag).await?;
        let mut out = items;
        out.truncate(limit);
        Ok(out)
    }

    async fn retrieve_semantic(
        &self,
        topic: Option<&str>,
        query: &str,
        k: usize,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        // Route through the search endpoint.  When `topic` is None, fall back
        // to "global" so the URL is valid; the server's scope-visibility logic
        // still surfaces Global-scoped items regardless of the topic segment.
        let topic_str = topic.unwrap_or("global");
        AgentMemoryClient::search(self, topic_str, query, k).await
    }

    async fn retrieve_related(
        &self,
        topic: &str,
        query: &str,
        k: usize,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        // The REST API does not yet expose a dedicated graph-expanded retrieval
        // endpoint.  We forward to the hybrid semantic search endpoint, which
        // already applies BM25 + vector fusion.  Graph expansion is therefore
        // not performed in proxy mode — a future REST endpoint can add it
        // without changing this method signature.
        AgentMemoryClient::search(self, topic, query, k).await
    }

    async fn get_item(&self, key: &str) -> Result<Option<MemoryItem>> {
        AgentMemoryClient::get_item(self, key).await
    }

    /// spec-04: usage counters are **not available over the trait path** on the
    /// HTTP client.
    ///
    /// The client is a thin proxy; the record only exists server-side, and the
    /// item route exposes it as part of the `GET .../items/*key` response body
    /// which this client's typed `get_item` does not currently deserialise (it
    /// maps only key/content/metadata). Returning a fabricated zero record would
    /// be a lying API, so this reports `None` — the same answer as "never used",
    /// which is why the doc says so explicitly rather than leaving it implicit.
    async fn usage_for(&self, _key: &str) -> Result<Option<crate::types::UsageRecord>> {
        Ok(None)
    }

    async fn archive_item(&self, key: &str) -> Result<()> {
        AgentMemoryClient::archive_item(self, key).await
    }

    async fn consolidate(&self, opts: ConsolidateOptions) -> Result<ConsolidationReport> {
        AgentMemoryClient::consolidate(self, opts).await
    }

    async fn catalog(&self, topic: &str) -> Result<Vec<crate::types::CatalogEntry>> {
        AgentMemoryClient::catalog(self, topic).await
    }

    async fn upsert_insight(&self, item: MemoryItem) -> Result<crate::types::UpsertOutcome> {
        AgentMemoryClient::upsert_insight(self, item).await
    }

    async fn search_with_type(
        &self,
        query: &str,
        topic: &str,
        k: usize,
        type_filter: Option<String>,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        AgentMemoryClient::search_with_type(self, query, topic, k, type_filter).await
    }
}
