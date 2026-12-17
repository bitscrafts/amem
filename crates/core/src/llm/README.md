# llm — Layer 3 LLM conflict validation

The `llm` module provides an optional third layer of semantic conflict validation
for `consolidate.rs`, sitting on top of the always-active Jaccard (Layer 1) and
cosine (Layer 2) duplicate detection.

Only compiled when the `llm` cargo feature is enabled:

```toml
agent-memory-core = { path = "agent-memory-core", features = ["llm"] }
```

Removing the feature produces zero behaviour change in Layers 1 and 2.

## Module layout

```
llm/
├── mod.rs        — LlmConfig, OllamaClient (local + cloud)
├── prompts.rs    — CONFLICT_SYSTEM / CONFLICT_USER_TEMPLATE / MERGE_SYSTEM / MERGE_USER_TEMPLATE constants
└── validator.rs  — PairValidator<T>, ConflictValidator, MergeSynthesiser, ConsolidationEnhancer, LlmEnhancer
```

## Three-layer consolidation pipeline

| Layer | Trigger | Action | Deps |
|-------|---------|--------|------|
| 1 — Jaccard | similarity ≥ 0.95 | auto-merge | none |
| 2 — Cosine | cosine ≥ 0.92 (stored ONNX embeddings) | semantic auto-merge | `fastembed-onnx` |
| 3 — LLM | cosine in [0.75, 0.92) | conflict validation via Ollama | `llm` feature |

## `LlmConfig`

Loaded from `<data_dir>/llm-config.json` at `AgentMemory::new`. If the file
does not exist, Layer 3 is inactive and `llm_calls_made` stays 0.

```json
{
  "base_url":       "http://host:11434",
  "model":          "nemotron-3-nano:30b",
  "api_key":        null,
  "timeout_secs":   90,
  "max_retries":    3,
  "max_concurrent": 2
}
```

For cloud Ollama (glm-5.2:cloud via ollama.com):

```json
{
  "base_url": "https://ollama.com",
  "model":    "glm-5.2:cloud",
  "api_key":  "<OLLAMA_API_KEY>"
}
```

Per-request override: pass `llm_config` in the `POST /v1/memory/consolidate`
body — takes precedence over the file-loaded config.

## `OllamaClient`

Minimal `reqwest` wrapper. Uses `"format": "json"` on every call to force valid
JSON output from Ollama, eliminating most parse failures.

- Local endpoint: no `Authorization` header
- Cloud endpoint: `Authorization: Bearer <api_key>`
- Retry policy: exponential back-off on HTTP 429 and 5xx (up to `max_retries`)
- Graceful degrade: network error → returns `None` → pair skipped, report shows `llm_calls_made > 0`

## `ConsolidationEnhancer` — injection seam

`consolidate()` takes `Option<&dyn ConsolidationEnhancer>`:

```rust
pub async fn consolidate(
    store: &RedbStore,
    vector: &dyn VectorBackend,
    opts: &ConsolidateOptions,
    #[cfg(feature = "llm")]
    enhancer: Option<&dyn ConsolidationEnhancer>,
) -> Result<ConsolidationReport>
```

`consolidate.rs` has zero knowledge of `OllamaClient` or prompt strings.
`LlmEnhancer` is constructed in `memory.rs` and injected here.

## `LlmEnhancer`

Implements `ConsolidationEnhancer`:

- Runs up to `max_concurrent` conflict validations in parallel via `tokio::Semaphore`
- Counts total LLM API calls via `AtomicUsize`
- Filters false positives (LLM returns `is_real_conflict: false`) before returning plans
- Reports false-positive count in `ConsolidationReport.conflicts_false_positive`

## Conflict resolution actions

The LLM returns one or more ranked `resolution_options`, each with an `action`:

| Action | Meaning | Auto-applied |
|--------|---------|-------------|
| `archive_a` / `archive_b` | Retire the older / superseded item | yes |
| `deprecate_a` / `deprecate_b` | Soft-retire; keep for history | yes |
| `merge` | Combine both into one canonical item (via `MergeSynthesiser`) | yes |
| `tag_conflict` | Leave both; mark with `#conflict` tag | yes |
| `keep_both` | Items are not actually in conflict — no-op | yes (no-op) |
| `mark_conditional` | Both are true but in different contexts | no |

`auto_resolvable: true` in a plan means `apply_plans()` in `consolidate.rs`
will act on that plan in the same consolidation run. All writes are sequential
(one at a time) to satisfy redb's single-writer constraint.

## `MergeSynthesiser`

Calls the LLM to synthesise merged content for a `(a, b)` pair whose
conflict plan recommends `"merge"`. Added to `validator.rs` alongside
`ConflictValidator`.

```rust
pub struct MergeSynthesiser { ... }

impl MergeSynthesiser {
    pub async fn synthesise(
        &self,
        a: &MemoryItem,
        b: &MemoryItem,
        explanation: &str,
    ) -> Option<MergedContent>
}
```

Uses `MERGE_SYSTEM` + `MERGE_USER_TEMPLATE` from `prompts.rs`. Returns `None`
on LLM failure (graceful degradation — the merge is simply skipped).

## `ConsolidationEnhancer::synthesise_merge`

The `ConsolidationEnhancer` trait now exposes:

```rust
async fn synthesise_merge(
    &self,
    a: &MemoryItem,
    b: &MemoryItem,
    explanation: &str,
) -> Option<MergedContent>;
```

`LlmEnhancer` delegates to `MergeSynthesiser::synthesise`. This is a single
sequential call — no semaphore needed because merges are few and
`apply_plans()` processes them one at a time.

## `disable_llm` flag

`ConsolidateOptions` now has `disable_llm: bool` (default `false`).

When `true`, `AgentMemory::consolidate()` skips Layer 3 entirely, regardless
of any LLM config. This lets callers run a fast decay/merge pass (Layers 1+2)
without LLM latency on a per-request basis.

REST: pass `"disable_llm": true` in the `POST /v1/memory/consolidate` body.

## Model recommendations

| Endpoint | Model | Notes |
|----------|-------|-------|
| Local (`http://host:11434`) | `nemotron-3-nano:30b` | 7.26 tok/s, reliable tool-calling, no workarounds |
| Cloud (`https://ollama.com`) | `glm-5.2:cloud` | GLM 5.2 (Z.ai), agentic tasks, 171K pulls |

Avoid `qwen3.6:35b-a3b` as default — requires two Ollama bug workarounds
(see `docs/hermes-host-optimization/` findings).
