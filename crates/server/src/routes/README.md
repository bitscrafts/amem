# routes — HTTP route handlers

All REST API route handlers for `agent-memory-server`. Each handler is a thin
`axum` function that calls `AgentMemory` (via `Arc<dyn MemoryService>`) and
serialises the result to JSON. No algorithmic logic lives here.

## Route table

| Method   | Path | Auth | Handler |
|----------|------|------|---------|
| `GET`    | `/v1/health` | none (structurally exempt) | `health::health` |
| `POST`   | `/v1/memory/:topic/insights` | bearer | `insights::store_insight` |
| `GET`    | `/v1/memory/:topic/search` | bearer | `search::search` |
| `GET`    | `/v1/memory/:topic/tag/:tag` | bearer | `tags::by_tag` |
| `GET`    | `/v1/memory/:topic/items/*key` | bearer | `items::get_item` |
| `DELETE` | `/v1/memory/:topic/items/*key` | bearer | `items::delete_item` |
| `POST`   | `/v1/memory/consolidate` | bearer | `consolidate::trigger_consolidate` |

## Router construction and auth wiring

```rust
Router::new()
    // Protected routes:
    .route("/v1/memory/:topic/insights", post(insights::store_insight))
    .route("/v1/memory/:topic/search",   get(search::search))
    .route("/v1/memory/:topic/tag/:tag", get(tags::by_tag))
    // *key wildcard captures slash-containing keys without percent-encoding.
    .route("/v1/memory/:topic/items/*key", get(items::get_item).delete(items::delete_item))
    .route("/v1/memory/consolidate",     post(consolidate::trigger_consolidate))
    // Auth middleware applied to all routes above.
    .layer(middleware::from_fn_with_state(state.clone(), bearer_auth))
    // Health added AFTER the layer — structurally bypasses auth.
    .route("/v1/health", get(health::health))
    .with_state(state)
```

Key axum 0.7 detail: `.layer()` only applies to routes defined **before** the call.
Adding `/v1/health` after the layer means it **cannot** receive the auth middleware
regardless of `state.bearer_token`, without any path-matching logic inside the
middleware itself.

Path syntax is axum 0.7 / matchit 0.7 `:param`, not the `{param}` syntax used by
axum 0.8+.

## Authentication (`auth.rs`)

`bearer_auth` is an axum middleware function (`from_fn_with_state`):

- `state.bearer_token == None` → all requests pass through (auth disabled).
- `state.bearer_token == Some(expected)` → request must carry
  `Authorization: Bearer <expected>` exactly; otherwise `401 Unauthorized` is
  returned without calling the next handler.

Comparison is direct string equality (constant-time via Rust's `==`).

## Handlers

### `GET /v1/health`

No auth, no state access. Returns:

```json
{"status": "ok", "timestamp": "2026-07-04T16:00:00Z"}
```

Always `200 OK`. Used by container healthcheck probes and load balancer liveness
checks.

### `POST /v1/memory/:topic/insights`

Store or overwrite a memory item scoped to `topic`.

Request body:
```json
{
  "key":        "my-insight-001",
  "content":    "Process pooling gives 10x speedup.",
  "tags":       ["performance", "process-pooling"],
  "related_topics": ["pi-agent-rust"],
  "scope":      {"type": "topic"},
  "importance": 0.8
}
```

`scope` variants: `{"type":"topic"}`, `{"type":"global"}`,
`{"type":"shared","topics":["a","b"]}`.

`tags`, `related_topics`, `importance` are optional (default: `[]`, `[]`, `0.5`).

Response:
```json
{"key": "my-insight-001"}
```

`400` on malformed JSON; `500` on storage error.

### `GET /v1/memory/:topic/search?q=&k=`

Hybrid RRF semantic search over items visible to `topic` (topic-scoped + global +
shared-with-topic). BM25, vector ANN, and graph-expanded vector lanes are fused via
Reciprocal Rank Fusion (k=60), then a temporal decay multiplier is applied.

Query parameters:
- `q` (required): search query string
- `k` (optional, default 10): max results to return

Response:
```json
{
  "results": [
    {
      "key":      "my-insight-001",
      "content":  "Process pooling gives 10x speedup.",
      "score":    0.0164,
      "metadata": {
        "topic":          "demo-repo-orchestration",
        "related_topics": [],
        "tags":           ["performance"],
        "scope":          {"type": "topic"},
        "timestamp":      "2026-07-04T16:00:00Z",
        "importance":     0.8
      }
    }
  ]
}
```

`400` if `q` is missing; `500` on search error. Returns `{"results":[]}` (not an
error) when the index is below `calibration_sample_size` or no results match.

### `GET /v1/memory/:topic/tag/:tag`

Return all items tagged with `tag` that are visible to `topic`, most recently
stored first.

Response: same structure as search results but without `score`.

### `GET /v1/memory/:topic/items/*key`

Retrieve a single live memory item by its exact key.

The `*key` wildcard captures the full remainder of the path, so keys containing
`/` (e.g. `agent-memory/architecture/three-layer-consolidation`) do **not** need
percent-encoding:

```text
GET /v1/memory/agent-memory/items/agent-memory/architecture/three-layer-consolidation
```

Response on success (`200 OK`):
```json
{
  "key": "agent-memory/architecture/three-layer-consolidation",
  "content": "The consolidation engine uses three layers...",
  "metadata": {
    "topic": "agent-memory",
    "related_topics": [],
    "tags": ["architecture"],
    "scope": {"type": "topic", "topic": "agent-memory"},
    "timestamp": "2026-07-06T03:00:00Z",
    "importance": 0.8
  }
}
```

Returns `404 Not Found` if the key is absent, archived, or hard-deleted.

### `DELETE /v1/memory/:topic/items/*key`

Archive (soft-delete) a memory item immediately.

Moves the item from the live `ITEMS` table into `ARCHIVE` in one atomic write
transaction, removing all index entries. After `ConsolidateOptions::archive_grace_days`
(default 14 days), the item is eligible for hard deletion on the next consolidation run.

- `204 No Content` on success.
- `404 Not Found` if the key does not exist in the live table.

### `POST /v1/memory/consolidate`

Trigger a decay/merge/eviction pass. Body is optional (all fields have defaults):

```json
{
  "half_life_days":             29.5,
  "decay_floor":                0.05,
  "archive_grace_days":         14.0,
  "merge_similarity_threshold": 0.95,
  "recalibrate_quantizer":      false,
  "cosine_merge_threshold":     0.92,
  "cosine_llm_threshold":       0.75,
  "disable_llm":                false,
  "llm_config": null
}
```

`disable_llm: true` skips Layer 3 LLM validation for this single request,
regardless of any `llm-config.json` or inline `llm_config`. Use this for fast
decay/duplicate-merge passes without LLM latency.

Response: `ConsolidationReport` as JSON:
```json
{
  "duplicates_merged":         2,
  "semantic_duplicates_merged": 0,
  "conflicts_detected":        1,
  "conflicts_false_positive":  0,
  "conflicts_validated":       1,
  "conflict_plans":            [...],
  "llm_calls_made":            1,
  "memories_archived":         5,
  "memories_hard_deleted":     1,
  "quantizer_recalibrated":    false,
  "plans_merged":              0,
  "plans_archived":            1,
  "plans_tagged":              0,
  "eviction":                  {"candidates": 0, "evicted": 0, "...": "..."},
  "condensations_excluded":    0
}
```

New fields (`plans_*`) count the results of automatically applying
`auto_resolvable: true` conflict plans. `plans_archived` includes items
archived by both archive/deprecate actions and by merge (absorbed key).

`eviction` (spec-08 Part B) mirrors `agent_memory_core::condense::EvictionReport`
field-for-field — all-zero unless the request set `evict_archived: true` (the
default is `false`; no caller that omits it can trigger a hard delete).
`condensations_excluded` counts items skipped in the snapshot/synthesis passes
because they are condensations (R12) — zero in any store with no condensations.

## Error handling (`error.rs`)

`ApiError` wraps `agent_memory_core::Error` and implements `IntoResponse`:

| Core error variant | HTTP status |
|--------------------|-------------|
| `Error::NotFound`  | `404` |
| `Error::BadRequest` / `Error::InvalidConfig` | `400` |
| anything else | `500` |

JSON body: `{"error": "<human-readable message>"}`.
