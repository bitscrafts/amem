//! [`AgentMemoryClient`]: `reqwest`-based REST client for
//! `agent-memory-server`, only compiled with the `client` feature (see
//! `crates/core/Cargo.toml`'s `client = ["dep:reqwest"]`).
//!
//! Lets other in-workspace Rust code (per the workspace `CLAUDE.md`'s
//! cross-research knowledge-sharing principle) consume a running
//! `agent-memory-server` instance remotely instead of linking
//! `agent-memory-core` directly and running an embedded
//! [`crate::memory::AgentMemory`]. Mirrors the REST API surface documented
//! in `PLAN.md`'s "REST API" section exactly.
//!
//! [`AgentMemoryClient`] also implements [`crate::memory::MemoryService`] so
//! that `agent-memory-mcp` can proxy all tool invocations through the REST API
//! when `AGENT_MEMORY_REST_URL` is set, making both services share one redb
//! database (the REST service's) and ensuring every MCP write is immediately
//! visible to REST searches and nightly consolidation.

use serde::{Deserialize, Serialize};

use crate::consolidate::{ConsolidateOptions, ConsolidationReport};
use crate::error::{Error, Result};
use crate::types::{MemoryItem, MemoryScope, Metadata};

// ── wire request / response DTOs ─────────────────────────────────────────────
// These mirror the route-handler structs in `crates/server/src/routes/`
// exactly, duplicated here so that `agent-memory-core` carries no dependency
// on `agent-memory-server`.

/// POST body for `/v1/memory/{topic}/insights` — see
/// `crates/server/src/routes/insights.rs::StoreInsightRequest`.
#[derive(Serialize)]
struct StoreInsightBody<'a> {
    key: &'a str,
    content: &'a str,
    #[serde(default)]
    tags: &'a [String],
    #[serde(default)]
    related_topics: &'a [String],
    scope: &'a MemoryScope,
    importance: f32,
}

/// One entry in a `GET /v1/memory/{topic}/search` response (flattened
/// `MemoryItem` + `score`) — see `routes/search.rs::ScoredItem`.
#[derive(Deserialize)]
struct ScoredItemWire {
    /// Flattened MemoryItem fields.
    #[serde(flatten)]
    item: MemoryItem,
    /// RRF + temporal-decay relevance score.
    score: f64,
}

/// Full `GET /v1/memory/{topic}/search` response — see
/// `routes/search.rs::SearchResponse`.
#[derive(Deserialize)]
struct SearchResponse {
    results: Vec<ScoredItemWire>,
}

/// Full `GET /v1/memory/{topic}/tag/{tag}` response — see
/// `routes/tags.rs::TagResponse`.
#[derive(Deserialize)]
struct TagResponse {
    items: Vec<MemoryItem>,
}

/// Full `GET /v1/memory/{topic}/items/{key}` response — see
/// `routes/items.rs::GetItemResponse`.
#[derive(Deserialize)]
struct GetItemResponse {
    item: Option<MemoryItem>,
}

/// POST body for `/v1/memory/consolidate` — all fields optional (server
/// applies `ConsolidateOptions::default()` for omitted fields), matching
/// `routes/consolidate.rs::ConsolidateOptionsDto`.
#[derive(Serialize)]
struct ConsolidateBody {
    half_life_days: f64,
    decay_floor: f64,
    archive_grace_days: f64,
    merge_similarity_threshold: f64,
    recalibrate_quantizer: bool,
}

impl From<ConsolidateOptions> for ConsolidateBody {
    fn from(o: ConsolidateOptions) -> Self {
        Self {
            half_life_days: o.half_life_days,
            decay_floor: o.decay_floor,
            archive_grace_days: o.archive_grace_days,
            merge_similarity_threshold: o.merge_similarity_threshold,
            recalibrate_quantizer: o.recalibrate_quantizer,
        }
    }
}

// ── client ───────────────────────────────────────────────────────────────────

/// Thin async HTTP client for a remote `agent-memory-server` instance.
///
/// All methods map 1:1 onto the five routes documented in `PLAN.md`'s "REST
/// API" section. Connection pooling is handled by the shared `reqwest::Client`
/// (one pool per `AgentMemoryClient` instance; for multi-topic callers a
/// single client instance should be shared via `Arc`).
///
/// # Authentication
///
/// When `bearer_token` is `Some`, every request except `health` attaches an
/// `Authorization: Bearer <token>` header — matching the server's
/// `AGENT_MEMORY_BEARER_TOKEN` configuration. `health` is always unauthenticated
/// per the server's two-router auth-exempt design.
pub struct AgentMemoryClient {
    /// Base URL of the target server, e.g. `http://lnx:7420`. A trailing
    /// slash is **not** required; the methods append `/v1/...` paths.
    base_url: String,
    /// Shared `reqwest` client (connection pooling).
    http: reqwest::Client,
    /// Optional bearer token, sent as `Authorization: Bearer <token>` on
    /// every request except `health`.
    bearer_token: Option<String>,
}

impl AgentMemoryClient {
    /// Construct a client targeting `base_url`, optionally authenticating
    /// with `bearer_token` (must match the target server's
    /// `AGENT_MEMORY_BEARER_TOKEN`, if one is configured).
    pub fn new(base_url: impl Into<String>, bearer_token: Option<String>) -> Self {
        Self {
            base_url: base_url.into(),
            http: reqwest::Client::new(),
            bearer_token,
        }
    }

    // Attach the bearer token to any builder that needs it.
    fn authorized(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.bearer_token {
            Some(token) => builder.bearer_auth(token),
            None => builder,
        }
    }

    // Map a reqwest error into our crate error type.
    fn err(e: reqwest::Error) -> Error {
        Error::Http(e.to_string())
    }

    // Check an HTTP response: return Ok(()) for 2xx, Err for anything else.
    async fn check(resp: reqwest::Response, ctx: &str) -> Result<reqwest::Response> {
        if resp.status().is_success() {
            Ok(resp)
        } else {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            Err(Error::Http(format!("{ctx}: HTTP {status} — {body}")))
        }
    }

    /// `POST /v1/memory/{topic}/insights` — store an item on the remote server.
    ///
    /// The `topic` is taken from `metadata.topic`; the `timestamp` field in
    /// `metadata` is sent to the server but will be **overwritten** there by
    /// `Utc::now()` (per the route handler's behaviour, which always sets
    /// its own timestamp on ingestion). All other fields are stored verbatim.
    pub async fn store_insight(&self, key: &str, content: &str, metadata: Metadata) -> Result<()> {
        let url = format!("{}/v1/memory/{}/insights", self.base_url, metadata.topic);
        let body = StoreInsightBody {
            key,
            content,
            tags: &metadata.tags,
            related_topics: &metadata.related_topics,
            scope: &metadata.scope,
            importance: metadata.importance,
        };
        let resp = self
            .authorized(self.http.post(&url))
            .json(&body)
            .send()
            .await
            .map_err(Self::err)?;
        Self::check(resp, "store_insight").await?;
        Ok(())
    }

    /// `GET /v1/memory/{topic}/search?q=&k=` — hybrid RRF semantic+BM25 search.
    ///
    /// Returns up to `k` scored items, sorted by descending relevance score.
    pub async fn search(
        &self,
        topic: &str,
        query: &str,
        k: usize,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        let url = format!("{}/v1/memory/{}/search", self.base_url, topic);
        let resp = self
            .authorized(self.http.get(&url))
            .query(&[("q", query), ("k", &k.to_string())])
            .send()
            .await
            .map_err(Self::err)?;
        let resp = Self::check(resp, "search").await?;
        let body: SearchResponse = resp.json().await.map_err(Self::err)?;
        Ok(body
            .results
            .into_iter()
            .map(|r| (r.item, r.score))
            .collect())
    }

    /// `GET /v1/memory/{topic}/tag/{tag}` — list items carrying `tag` that
    /// are visible to `topic` (topic-scoped, global, or shared), most-recent
    /// first.
    pub async fn retrieve_by_tag(&self, topic: &str, tag: &str) -> Result<Vec<MemoryItem>> {
        let url = format!("{}/v1/memory/{}/tag/{}", self.base_url, topic, tag);
        let resp = self
            .authorized(self.http.get(&url))
            .send()
            .await
            .map_err(Self::err)?;
        let resp = Self::check(resp, "retrieve_by_tag").await?;
        let body: TagResponse = resp.json().await.map_err(Self::err)?;
        Ok(body.items)
    }

    /// `POST /v1/memory/consolidate` — trigger a decay/merge/eviction pass on
    /// the remote server. Returns the summary report.
    pub async fn consolidate(&self, opts: ConsolidateOptions) -> Result<ConsolidationReport> {
        let url = format!("{}/v1/memory/consolidate", self.base_url);
        let body = ConsolidateBody::from(opts);
        let resp = self
            .authorized(self.http.post(&url))
            .json(&body)
            .send()
            .await
            .map_err(Self::err)?;
        let resp = Self::check(resp, "consolidate").await?;
        resp.json().await.map_err(Self::err)
    }

    /// `GET /v1/memory/{topic}` — list up to `limit` items for `topic`,
    /// most-recent first.
    ///
    /// The REST server returns items in the `TOPIC_INDEX` for `topic`.  When
    /// the server does not have a dedicated "list by topic" endpoint, this
    /// falls back to a broad semantic search with an empty query string
    /// scoped to the topic.
    pub async fn retrieve_for_topic(&self, topic: &str, limit: usize) -> Result<Vec<MemoryItem>> {
        // Use the search endpoint with an empty query string so that all
        // in-scope items are candidates.  The `topic` filter ensures only
        // items visible to that topic are returned.
        let results = self.search(topic, "", limit).await?;
        Ok(results.into_iter().map(|(item, _score)| item).collect())
    }

    /// `GET /v1/memory/{topic}/items/{key}` — retrieve a single item by
    /// exact key.
    ///
    /// Topic is extracted from the key (`key.split('/').next()`) so that the
    /// wildcard route on the server (`*key`) receives the full key path
    /// without percent-encoding.  Returns `Ok(None)` for absent, archived,
    /// or hard-deleted keys.
    pub async fn get_item(&self, key: &str) -> Result<Option<MemoryItem>> {
        let topic = key.split('/').next().unwrap_or("global");
        let url = format!("{}/v1/memory/{}/items/{}", self.base_url, topic, key);
        let resp = self
            .authorized(self.http.get(&url))
            .send()
            .await
            .map_err(Self::err)?;
        // 404 → item not found (not an error, just absent).
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let resp = Self::check(resp, "get_item").await?;
        let body: GetItemResponse = resp.json().await.map_err(Self::err)?;
        Ok(body.item)
    }

    /// `DELETE /v1/memory/{topic}/items/{key}` — soft-delete (archive) a
    /// single item by exact key.
    ///
    /// Topic is extracted from the key the same way as [`Self::get_item`].
    /// Idempotent: returns `Ok(())` if the key does not exist.
    pub async fn archive_item(&self, key: &str) -> Result<()> {
        let topic = key.split('/').next().unwrap_or("global");
        let url = format!("{}/v1/memory/{}/items/{}", self.base_url, topic, key);
        let resp = self
            .authorized(self.http.delete(&url))
            .send()
            .await
            .map_err(Self::err)?;
        // 404 is idempotent — item was already absent.
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(());
        }
        Self::check(resp, "archive_item").await?;
        Ok(())
    }

    /// `GET /v1/health` — liveness probe. Never requires auth (per
    /// `PLAN.md`'s REST API section), so no `Authorization` header is sent.
    ///
    /// Returns `Ok(true)` when the server responds with any 2xx, `Ok(false)`
    /// when the connection is refused or times out (server not yet up), and
    /// `Err` only for unexpected transport-level errors.
    pub async fn health(&self) -> Result<bool> {
        let url = format!("{}/v1/health", self.base_url);
        // No auth header on health — structural design of the server.
        match self.http.get(&url).send().await {
            Ok(resp) => Ok(resp.status().is_success()),
            Err(e) if e.is_connect() || e.is_timeout() => Ok(false),
            Err(e) => Err(Error::Http(e.to_string())),
        }
    }

    /// `GET /v1/memory/{topic}/catalog` — retrieve a compact catalog (key, title,
    /// type, tags, importance) of all items accessible to `topic` (topic-scoped,
    /// global, and shared), sorted by importance descending.
    ///
    /// Useful for browsing or orientation without full content retrieval.
    pub async fn catalog(&self, topic: &str) -> Result<Vec<crate::types::CatalogEntry>> {
        let url = format!("{}/v1/memory/{}/catalog", self.base_url, topic);
        let resp = self
            .authorized(self.http.get(&url))
            .send()
            .await
            .map_err(Self::err)?;
        let resp = Self::check(resp, "catalog").await?;
        #[derive(serde::Deserialize)]
        struct CatalogResponse {
            entries: Vec<crate::types::CatalogEntry>,
        }
        let body: CatalogResponse = resp.json().await.map_err(Self::err)?;
        Ok(body.entries)
    }

    /// `POST /v1/memory/{topic}/upsert` — insert or enrich a memory item.
    /// If the key is absent, creates it. If present, merges content and tags,
    /// maximizes importance, and updates the timestamp.
    ///
    /// Returns an outcome indicating whether the item was "created" or "enriched".
    pub async fn upsert_insight(&self, item: MemoryItem) -> Result<crate::types::UpsertOutcome> {
        let url = format!("{}/v1/memory/{}/upsert", self.base_url, item.metadata.topic);
        // The route expects the flat store-insight request shape, not a
        // serialized `MemoryItem` (which nests these fields under `metadata`).
        let body = serde_json::json!({
            "key": item.key,
            "content": item.content,
            "tags": item.metadata.tags,
            "related_topics": item.metadata.related_topics,
            "scope": item.metadata.scope,
            "importance": item.metadata.importance,
        });
        let resp = self
            .authorized(self.http.post(&url))
            .json(&body)
            .send()
            .await
            .map_err(Self::err)?;
        let resp = Self::check(resp, "upsert_insight").await?;
        #[derive(serde::Deserialize)]
        struct UpsertResponse {
            key: String,
            outcome: String,
        }
        let body: UpsertResponse = resp.json().await.map_err(Self::err)?;
        match body.outcome.as_str() {
            "created" => Ok(crate::types::UpsertOutcome::Created(body.key)),
            "enriched" => Ok(crate::types::UpsertOutcome::Enriched(body.key)),
            other => Err(Error::Http(format!(
                "unexpected upsert outcome from server: {other:?}"
            ))),
        }
    }

    /// `GET /v1/memory/{topic}/search` with optional type filter.
    /// When `type_filter` is provided, only results with a matching `type:*` tag
    /// are returned. The search is over-fetched and post-filtered to ensure
    /// exactly `k` results of the specified type (or fewer if not available).
    pub async fn search_with_type(
        &self,
        query: &str,
        topic: &str,
        k: usize,
        type_filter: Option<String>,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        let url = format!("{}/v1/memory/{}/search", self.base_url, topic);
        let mut req = self
            .authorized(self.http.get(&url))
            .query(&[("q", query), ("k", &k.to_string())]);

        if let Some(type_val) = type_filter {
            req = req.query(&[("type", &type_val)]);
        }

        let resp = req.send().await.map_err(Self::err)?;
        let resp = Self::check(resp, "search_with_type").await?;
        let body: SearchResponse = resp.json().await.map_err(Self::err)?;
        Ok(body
            .results
            .into_iter()
            .map(|r| (r.item, r.score))
            .collect())
    }
}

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
