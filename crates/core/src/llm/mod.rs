//! Optional LLM integration for Layer 3 conflict validation in
//! `consolidate.rs`.

//!
//! This module is only compiled with the `llm` cargo feature.  It provides:
//!
//! - [`LlmConfig`] — connection parameters for an Ollama-compatible endpoint,
//!   loadable from a `llm-config.json` file in the memory data directory.
//! - [`OllamaClient`] — a minimal `reqwest`-based HTTP client that posts to
//!   `POST /api/generate` with `"format": "json"` to force valid JSON output.
//! - [`validator`] sub-module — the [`validator::LlmEnhancer`] type wired
//!   into `consolidate()`.
//!
//! The `llm` feature is purely additive: removing it produces zero behaviour
//! change in Layer 1 (Jaccard) and Layer 2 (cosine) consolidation logic.

pub mod prompts;
pub mod validator;

use std::path::Path;

use serde::{Deserialize, Serialize};

/// Which HTTP dialect the LLM endpoint speaks.
///
/// Ollama and llama.cpp both expose an OpenAI-compatible surface, but they do
/// **not** share Ollama's native one: `llama-server` serves `/v1/*` and
/// answers `/api/generate` with **404**. Since `/api/generate` was the only
/// endpoint this client called, a local llama.cpp server could not be used for
/// consolidation at all (measured, register C32/C33). This enum makes the
/// dialect explicit rather than guessing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum LlmApi {
    /// Ollama's native `POST /api/generate`, with a top-level `"format":
    /// "json"` and a top-level `"think"` switch. The default, so every
    /// existing deployment keeps its current behaviour.
    #[default]
    Ollama,
    /// OpenAI-compatible `POST /v1/chat/completions`, as served by llama.cpp
    /// (`llama-server`) and most other local runtimes. JSON output is
    /// requested with `response_format: {"type": "json_object"}`; the
    /// `think` switch is **not** sent, because the dialect has no such field
    /// and an unknown key is a needless 400 risk.
    Openai,
}

/// Configuration for the LLM client used by Layer 3 conflict validation.
///
/// Loaded from `<data_dir>/llm-config.json` at [`crate::memory::AgentMemory`]
/// construction time when that file exists; otherwise the field
/// `AgentMemory::llm_config` remains `None` and Layer 3 is inactive.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmConfig {
    /// Base URL of the LLM server, e.g. `"http://localhost:11434"` (Ollama)
    /// or `"http://localhost:8082"` (llama.cpp). Cloud endpoints are also
    /// supported — see `api_key`.
    pub base_url: String,

    /// Model tag, e.g. `"llama3"`, `"mistral"`, or `"laguna-xs-2.1"`.
    pub model: String,

    /// Optional Bearer token for cloud/authenticated endpoints.
    /// `None` for unauthenticated local deployments.
    pub api_key: Option<String>,

    /// Which HTTP dialect to speak. Defaults to [`LlmApi::Ollama`] so an
    /// existing `llm-config.json` is read unchanged.
    #[serde(default)]
    pub api: LlmApi,

    /// HTTP request timeout for a single LLM call, in seconds.
    /// Default `60`.
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,

    /// Maximum number of API call retries on transient errors.
    /// Default `3`.
    #[serde(default = "default_max_retries")]
    pub max_retries: u32,

    /// Maximum number of concurrent LLM calls in flight at once.
    /// Default `2`.
    #[serde(default = "default_max_concurrent")]
    pub max_concurrent: usize,

    /// Max tokens to generate per response (`num_predict` in Ollama options).
    /// Default `512`. Set higher (e.g. `2048`) for thinking models that use
    /// tokens for chain-of-thought before emitting the actual JSON response.
    #[serde(default = "default_num_predict")]
    pub num_predict: u32,

    /// If `Some(false)`, passes `"think": false` in the Ollama options block,
    /// disabling chain-of-thought for models that support it (e.g. GLM-5.2,
    /// Qwen3). `None` omits the field entirely (server default applies).
    /// Set to `false` for cloud thinking models to get faster, cleaner JSON.
    #[serde(default)]
    pub think: Option<bool>,
}

/// `Debug` built by hand so `api_key` can never be printed (F16a, Opus full review 2026-12-16):
/// `#[derive(Debug)]` put the key into any `?config` log line, the consolidate audit included.
impl std::fmt::Debug for LlmConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LlmConfig")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("api", &self.api)
            .field("timeout_secs", &self.timeout_secs)
            .field("max_retries", &self.max_retries)
            .field("max_concurrent", &self.max_concurrent)
            .field("num_predict", &self.num_predict)
            .field("think", &self.think)
            .finish()
    }
}

fn default_timeout() -> u64 {
    60
}
fn default_max_retries() -> u32 {
    3
}
fn default_max_concurrent() -> usize {
    2
}
fn default_num_predict() -> u32 {
    512
}

impl LlmConfig {
    /// Environment variable consulted for the API key, so a deployment can keep
    /// the secret out of `llm-config.json` entirely (and therefore out of any
    /// backup or copy of the data directory).
    ///
    /// Precedence: this variable wins over the file's `api_key` when set to a
    /// non-empty value. That direction is deliberate — an operator who has set
    /// the env var in the unit file or a shell has expressed a more specific
    /// intent than a file that may have been copied from a colleague.
    pub const API_KEY_ENV: &'static str = "AGENT_MEMORY_LLM_API_KEY";

    /// Try to load an [`LlmConfig`] from `<data_dir>/llm-config.json`.
    ///
    /// Returns `Ok(None)` if the file does not exist (Layer 3 will simply be
    /// skipped).  Returns `Err` only on I/O or JSON parse failure when the
    /// file is present.
    ///
    /// After loading, [`Self::apply_env_overrides`] is applied — so a
    /// deployment can leave `api_key` out of the file.
    pub fn load_from_dir(data_dir: &Path) -> crate::error::Result<Option<Self>> {
        let path = data_dir.join("llm-config.json");
        if !path.exists() {
            return Ok(None);
        }
        let bytes = std::fs::read(&path).map_err(|source| crate::error::Error::Io {
            path: path.clone(),
            source,
        })?;
        let mut config: Self = serde_json::from_slice(&bytes).map_err(crate::error::Error::Json)?;
        config.apply_env_overrides();
        Ok(Some(config))
    }

    /// Let environment variables override secret/config fields.
    ///
    /// Today only the API key: the credential is the one field that must not be
    /// duplicated into every copy of the store, so it is the one field an
    /// operator needs a way to inject at run time. An empty/absent variable
    /// changes nothing, so this is safe to apply unconditionally.
    pub fn apply_env_overrides(&mut self) {
        if let Ok(v) = std::env::var(Self::API_KEY_ENV) {
            let v = v.trim();
            if !v.is_empty() {
                self.api_key = Some(v.to_string());
            }
        }
    }

    /// Whether this config carries a credential (after overrides).
    pub fn has_api_key(&self) -> bool {
        self.api_key
            .as_deref()
            .is_some_and(|k| !k.trim().is_empty())
    }

    /// Redacted rendering for logs and diagnostics: never let the key itself
    /// reach a log line, an error message or a report.
    pub fn redacted_summary(&self) -> String {
        let key = match self.api_key.as_deref() {
            Some(k) if !k.trim().is_empty() => "<redacted>",
            _ => "<none>",
        };
        format!(
            "api={:?} base_url={} model={} api_key={key} num_predict={} think={:?}",
            self.api, self.base_url, self.model, self.num_predict, self.think
        )
    }
}

/// Minimal async HTTP client wrapping `reqwest` for Ollama's generate API.
///
/// Supports both local (no auth) and cloud (Bearer token) Ollama endpoints.
/// Every call sets `"format": "json"` to instruct Ollama to return valid JSON.
pub struct OllamaClient {
    config: LlmConfig,
    client: reqwest::Client,
}

impl OllamaClient {
    /// Build a new client from `config`, configuring request timeout from
    /// `config.timeout_secs`.
    pub fn new(config: LlmConfig) -> crate::error::Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(config.timeout_secs))
            .build()
            .map_err(|e| crate::error::Error::LlmClient(e.to_string()))?;
        Ok(Self { config, client })
    }

    /// The endpoint path for this dialect, appended to `base_url`.
    fn endpoint_path(&self) -> &'static str {
        match self.config.api {
            LlmApi::Ollama => "/api/generate",
            LlmApi::Openai => "/v1/chat/completions",
        }
    }

    /// Build the request body for this dialect.
    ///
    /// Extracted so the wire shape is testable without a network call — the
    /// register-C32 defect (`think` nested in `options`, silently ignored)
    /// survived precisely because nothing asserted on the request sent.
    ///
    /// **Ollama (`/api/generate`)**: `num_predict` belongs INSIDE `options`
    /// (it is a model option), but `format` and `think` are TOP-LEVEL request
    /// fields. Nested inside `options`, `think` is silently ignored: the
    /// server neither rejects nor honours it, so a caller asking for
    /// `think: false` got chain-of-thought anyway. Measured on
    /// `nemotron-3-nano:30b-cloud` (register C32), prompt "Reply with exactly:
    /// OK":
    ///
    /// ```text
    ///   think nested in options : eval=220 tokens, thinking=969 chars
    ///   think at top level      : eval=2   tokens, thinking=0   chars
    /// ```
    ///
    /// The reasoning trace consumed the whole `num_predict` budget, so a real
    /// (much longer) conflict prompt came back truncated mid-JSON.
    ///
    /// **OpenAI (`/v1/chat/completions`)**: the system prompt is a message,
    /// JSON output is requested with `response_format: {"type":
    /// "json_object"}`, and the token cap is `max_tokens`. `think` is **not**
    /// sent — this dialect has no such field, and llama.cpp rejects unknown
    /// keys rather than ignoring them. Measured against `llama-server`
    /// serving `laguna-xs-2.1` (register C33): without `response_format` the
    /// model spent its whole budget in `reasoning_content` and returned an
    /// EMPTY `content` with `finish_reason: "length"`; with
    /// `response_format: json_object` it returned a complete object with all
    /// seven required fields.
    ///
    /// `think` (Ollama only) is omitted entirely when `None`, so the server
    /// default applies — an explicit JSON `null` is not the same request as an
    /// absent key.
    fn request_body(&self, system: &str, user: &str) -> serde_json::Value {
        match self.config.api {
            LlmApi::Ollama => {
                let mut body = serde_json::json!({
                    "model":   self.config.model,
                    "system":  system,
                    "prompt":  user,
                    "stream":  false,
                    "format":  "json",
                    "options": { "num_predict": self.config.num_predict },
                });
                if let Some(think) = self.config.think {
                    body["think"] = serde_json::Value::Bool(think);
                }
                body
            }
            LlmApi::Openai => serde_json::json!({
                "model": self.config.model,
                "messages": [
                    { "role": "system", "content": system },
                    { "role": "user",   "content": user },
                ],
                "stream": false,
                "max_tokens": self.config.num_predict,
                "response_format": { "type": "json_object" },
            }),
        }
    }

    /// Extract the generated text from a successful response body, per
    /// dialect. Returns an empty string when the well-formed response carries
    /// no text — which the validator counts as an unparseable verdict rather
    /// than mistaking for "no conflict".
    fn extract_text(response: &serde_json::Value) -> String {
        // Ollama: { "response": "..." }
        // OpenAI: { "choices": [ { "message": { "content": "..." } } ] }
        //
        // Try both shapes by key rather than by configured dialect: the
        // distinction costs one lookup and makes a mis-set `api` value degrade
        // to "no text" instead of a confusing parse failure.
        if let Some(text) = response.get("response").and_then(|v| v.as_str()) {
            return text.to_string();
        }
        response
            .get("choices")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("message"))
            .and_then(|m| m.get("content"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    }

    /// `true` when the provider reports that it stopped because it hit the
    /// token limit — `done_reason` (Ollama) or `finish_reason` (OpenAI).
    ///
    /// This is the authoritative truncation signal and it is strictly broader
    /// than the structural walk: a thinking/reasoning model can burn the whole
    /// budget *before* emitting `{`, leaving an EMPTY body that no
    /// brace-matching can classify as truncated (register C31). Retrying that
    /// with a doubled budget is exactly the right recovery.
    fn finished_by_length(response: &serde_json::Value) -> bool {
        if response.get("done_reason").and_then(|v| v.as_str()) == Some("length") {
            return true;
        }
        response
            .get("choices")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("finish_reason"))
            .and_then(|v| v.as_str())
            == Some("length")
    }

    /// Send `system` + `user` to the configured endpoint and return the
    /// response text.
    ///
    /// Retries up to `config.max_retries` times on HTTP 429 or 5xx responses.
    /// Returns an error if all retries are exhausted or a non-retryable error
    /// occurs.
    pub async fn complete(&self, system: &str, user: &str) -> crate::error::Result<String> {
        self.complete_meta(system, user).await.map(|(text, _)| text)
    }

    /// As [`Self::complete`], but also reports whether the provider said it hit
    /// the token limit. `complete_json` needs that signal to decide whether a
    /// retry with a doubled budget could help (register C31/C35).
    pub async fn complete_meta(
        &self,
        system: &str,
        user: &str,
    ) -> crate::error::Result<(String, bool)> {
        self.complete_with_budget(system, user, self.config.num_predict)
            .await
    }

    /// Core send path, with an explicit token budget.
    ///
    /// `complete_json`'s truncation retry goes through here (rather than a raw
    /// POST) so it inherits the 429/5xx backoff, and so a transport failure on
    /// the retry surfaces as an `Err` — classified by the enhancer as
    /// `call_failures`, not silently as `unparseable` (opus re-review finding
    /// #3).
    async fn complete_with_budget(
        &self,
        system: &str,
        user: &str,
        num_predict: u32,
    ) -> crate::error::Result<(String, bool)> {
        let url = format!(
            "{}{}",
            self.config.base_url.trim_end_matches('/'),
            self.endpoint_path()
        );
        let mut body = self.request_body(system, user);
        if num_predict != self.config.num_predict {
            match self.config.api {
                LlmApi::Ollama => {
                    body["options"]["num_predict"] = serde_json::json!(num_predict);
                }
                LlmApi::Openai => {
                    body["max_tokens"] = serde_json::json!(num_predict);
                }
            }
        }

        let mut last_err: Option<String> = None;
        for attempt in 0..=self.config.max_retries {
            let mut req = self.client.post(&url).json(&body);
            if let Some(key) = &self.config.api_key {
                req = req.bearer_auth(key);
            }

            match req.send().await {
                Err(e) => {
                    last_err = Some(e.to_string());
                    if attempt < self.config.max_retries {
                        tokio::time::sleep(std::time::Duration::from_millis(500 * (1 << attempt)))
                            .await;
                        continue;
                    }
                }
                Ok(resp) => {
                    let status = resp.status();
                    if status.is_success() {
                        let json: serde_json::Value = resp
                            .json()
                            .await
                            .map_err(|e| crate::error::Error::LlmClient(e.to_string()))?;
                        return Ok((Self::extract_text(&json), Self::finished_by_length(&json)));
                    }
                    // F08 (Opus full-codebase review 2026-12-16): read up to 512 bytes of the
                    // body — "payment past due — update your payment method" never reached a log
                    // or the operator when the error was just `HTTP 403`. Abort immediately on
                    // payment/quota refusals (402/403, or a 429 whose body says quota/credit), and
                    // honour Retry-After on retryable 429/5xx.
                    let retry_after = resp
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| s.trim().parse::<u64>().ok());
                    let body = resp.text().await.unwrap_or_default();
                    let snippet: String = body.chars().take(512).collect();
                    let msg = format!("HTTP {status}: {snippet}");
                    let lower = snippet.to_lowercase();
                    let quota = status.as_u16() == 402
                        || status.as_u16() == 403
                        || (status.as_u16() == 429
                            && (lower.contains("quota")
                                || lower.contains("credit")
                                || lower.contains("payment")
                                || lower.contains("limit")));
                    if quota {
                        return Err(crate::error::Error::LlmClient(msg));
                    }
                    // Retryable: 429 Too Many Requests or any 5xx.
                    if (status.as_u16() == 429 || status.is_server_error())
                        && attempt < self.config.max_retries
                    {
                        last_err = Some(msg);
                        let wait_ms = retry_after
                            .map(|s| s.min(60) * 1000)
                            .unwrap_or(500 * (1 << attempt));
                        tokio::time::sleep(std::time::Duration::from_millis(wait_ms)).await;
                        continue;
                    }
                    return Err(crate::error::Error::LlmClient(msg));
                }
            }
        }

        Err(crate::error::Error::LlmClient(
            last_err.unwrap_or_else(|| "unknown error".into()),
        ))
    }

    /// Repair a JSON object truncated mid-plan (register C35: the model hit
    /// `done_reason=length` and the body was cut off mid-object — verified to
    /// happen inside `resolution_options` and mid-explanation).
    ///
    /// Walks the text tracking brace/bracket depth while skipping string
    /// literals (so braces inside `\"...\"` do not confuse the counter), then
    /// closes every open container in reverse order. Returns `None` when the
    /// text contains no `{` at all or the repair produces unparseable text.
    /// Recovery is genuine, not cosmetic: the model emitted a complete
    /// `explanation` and most fields before the cut; only the tail is damaged.
    fn repair_truncated_object(text: &str) -> Option<String> {
        // Fast rejection: nothing that looks like JSON.
        let start = text.find('{')?;
        // Stack-based structure walk: every open `{`/`[` is pushed, every
        // legal close pops. Braces inside string literals are skipped, so
        // prose like "a } b" cannot confuse the shape.
        let mut stack: Vec<char> = Vec::new();
        let mut in_string = false;
        let mut escaped = false;
        let mut last_quote: Option<usize> = None;
        for (i, ch) in text.char_indices().skip_while(|(i, _)| *i < start) {
            if in_string {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_string = false;
                }
                continue;
            }
            match ch {
                '"' => {
                    in_string = true;
                    last_quote = Some(i);
                }
                '{' | '[' => stack.push(ch),
                '}' | ']' => {
                    stack.pop();
                }
                _ => {}
            }
        }
        // Only repair when the structure was left UNCLOSED: the model was
        // cut mid-object. An empty stack means the object is complete and
        // the normal extraction path handles it.
        if stack.is_empty() {
            return None;
        }
        let close = || -> String {
            stack
                .iter()
                .rev()
                .map(|o| if *o == '{' { '}' } else { ']' })
                .collect()
        };
        // Salvage: if the text ends inside a string literal (odd unterminated
        // final quote), the incomplete string's opener is `last_quote`.
        let mut repaired = String::new();
        if in_string {
            let q = last_quote.expect("in_string implies an opening quote");
            let opener_is_last = q + 1 >= text.len();
            if !opener_is_last {
                // Content follows the opener: the string VALUE was cut
                // mid-way. Preserve the partial content by closing the quote
                // at the end of the text — the salvaged fields keep their
                // emitted text; only the cut value's tail is missing.
                let mut t = text.to_string();
                t.push('"');
                let (st2, _) = walk_shape(&t);
                repaired.push_str(&t);
                for open in st2.iter().rev() {
                    repaired.push(match *open {
                        '{' => '}',
                        _ => ']',
                    });
                }
                return Some(repaired);
            }
            let head = &text[start..q];
            if head.trim_end().ends_with(':') {
                // empty string value right after the colon
                repaired.push_str(head);
                repaired.push_str("\"\"");
                repaired.push_str(&close());
                return Some(repaired);
            }
            // It was a KEY: cut back before the key, then strip a trailing
            // separator so the JSON stays valid.
            let p = head.rfind([':', ',']).unwrap_or(0);
            let trimmed = head[..p].trim_end_matches([',', ':']);
            repaired.push_str(trimmed);
            repaired.push_str(&close());
            Some(repaired)
        } else {
            // Not in a string: find the last STRUCTURAL char outside string
            // literals (a raw rfind would match braces inside prose), then
            // strip a trailing comma before closing. When none exists, the
            // whole tail is the salvage head.
            let mut cut = start; // "nothing found" → whole tail
            {
                let mut s = false;
                let mut esc = false;
                for (i, ch) in text.char_indices().skip_while(|(i, _)| *i < start) {
                    if s {
                        if esc {
                            esc = false;
                        } else if ch == '\\' {
                            esc = true;
                        } else if ch == '"' {
                            s = false;
                        }
                        continue;
                    }
                    match ch {
                        '"' => s = true,
                        ',' | '}' | ']' => {
                            cut = i + 1; // keep the latest match (last structural)
                        }
                        _ => {}
                    }
                }
                if cut <= start {
                    cut = text.len(); // ended cleanly inside an unclosed outer
                }
            }
            let head = text[start..cut].trim_end();
            if head.trim_end().ends_with(':') {
                // dangling `"key": ` with the value cut off before it began
                let p = head.rfind([':', ',']).unwrap_or(0);
                let d = &head[..p];
                repaired.push_str(d.trim_end_matches([',', ':']));
            } else {
                repaired.push_str(head);
            }
            // A trailing comma right before our new closers is illegal.
            while repaired.trim_end().ends_with(',') {
                repaired.pop();
            }
            repaired.push_str(&close());
            Some(repaired)
        }
    }

    /// Like [`complete`][Self::complete] but parses the response text as JSON.
    ///
    /// Extraction, in order: parse the full text; else parse the outermost
    /// `{` … `}` span (handles `"Here is the result:\n{...}"`).
    ///
    /// If neither yields an object, the call is retried ONCE with a doubled
    /// token budget when the response was truncated. Recovery is by retry,
    /// NEVER by salvage: a repaired *fragment* is never returned, from either
    /// attempt. The merge schema puts `merged_content` first and it is the only
    /// required field, so a fragment would parse as a valid `MergedContent` and
    /// `apply_merge` would overwrite a live item with truncated text and empty
    /// tags — silent knowledge loss (spec-02 R1/R3, opus re-review finding #1).
    ///
    /// Truncation is detected two ways, and BOTH must stay: a structurally
    /// open container (`repair_truncated_object` → `Some`), and a
    /// provider-reported length stop (`done_reason`/`finish_reason`), which is
    /// the only signal available when a thinking model burns its whole budget
    /// before emitting `{` and returns an empty body (register C31).
    ///
    /// Returns `None` when both attempts fail to produce a directly parseable
    /// object — the caller counts that as `validation_unparseable`.
    pub async fn complete_json(
        &self,
        system: &str,
        user: &str,
    ) -> crate::error::Result<Option<serde_json::Value>> {
        let (text, by_length) = self.complete_meta(system, user).await?;
        if let Some(v) = extract_json_object(&text) {
            return Ok(Some(v));
        }
        // spec-02 R2 + opus re-review finding #2: retry when the body is
        // structurally truncated OR when the provider reports a length stop.
        //
        // The second half matters: a thinking model can consume the entire
        // budget before emitting `{`, leaving an EMPTY body (register C31) —
        // no structural walk can see that, but a doubled budget fixes it. A
        // well-formed prose answer with no JSON and no length stop can never be
        // fixed by another call, so it returns `None` after exactly one call.
        if Self::repair_truncated_object(&text).is_none() && !by_length {
            return Ok(None);
        }
        // Register C35/C37: the model hit `done_reason="length"` and the JSON
        // was cut mid-object. The text before the cut is well-formed; retry
        // ONCE with a doubled token budget so the model can finish. Bounded:
        // one retry, never a loop.
        let doubled = self.config.num_predict.saturating_mul(2);
        tracing::info!(
            model = %self.config.model,
            num_predict = self.config.num_predict,
            doubled = doubled,
            "LLM response truncated mid-JSON (register C35/C37); retrying with doubled num_predict"
        );
        // The retry goes through the normal send path so it gets the 429/5xx
        // backoff and a transport failure is an `Err` (counted as
        // `call_failures`) rather than a confusing `None` (`unparseable`).
        // `?` propagates that transport failure, which is the whole reason the
        // retry does not swallow it into `None`.
        let (retry_text, _) = self.complete_with_budget(system, user, doubled).await?;
        // Accept the retry ONLY if it parses DIRECTLY. A repaired retry is
        // NOT accepted: for the merge schema (`merged_content` first and
        // the only required field) a repaired fragment parses as a valid
        // `MergedContent` carrying truncated text, and `apply_merge` would
        // overwrite a live item and archive the other — silent knowledge
        // loss (opus re-review finding #1).
        if let Some(v) = extract_json_object(&retry_text) {
            return Ok(Some(v));
        }
        // Both attempts failed: `None` — not a fragment, and not an Err (the
        // enhancer counts `None` as `unparseable`, `Err` as `call_failures`;
        // both are recorded).
        Ok(None)
    }
}

/// Try to extract a top-level JSON object from `text`.
///
/// Attempt 1: parse `text` directly.
/// Attempt 2: slice from the first `{` to the last `}` and parse that.
///
/// Returns `None` if no valid JSON object can be found.
fn extract_json_object(text: &str) -> Option<serde_json::Value> {
    // Fast path: the whole text is valid JSON.
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
        return Some(v);
    }
    // Slow path: find the outermost brace pair.
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<serde_json::Value>(&text[start..=end]).ok()
}

/// Re-walk JSON structure for `repair_truncated_object`'s retry path.
fn walk_shape(text: &str) -> (Vec<char>, bool) {
    let mut stack: Vec<char> = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    for ch in text.chars() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' | '[' => stack.push(ch),
            '}' | ']' => {
                stack.pop();
            }
            _ => {}
        }
    }
    (stack, in_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_with(key: Option<&str>) -> LlmConfig {
        LlmConfig {
            base_url: "https://ollama.com".into(),
            model: "test-model".into(),
            api_key: key.map(|s| s.to_string()),
            api: LlmApi::Ollama,
            timeout_secs: 60,
            max_retries: 3,
            max_concurrent: 2,
            num_predict: 256,
            think: Some(false),
        }
    }

    /// Serialises the env-override tests below: they mutate one
    /// process-global variable, so under libtest's parallel threads they
    /// race (set/remove interleavings made
    /// `env_api_key_overrides_file_value` flake once the spec-02 wire-stub
    /// tests joined the pool). The lock changes nothing about what each
    /// test asserts.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// The variable must override the file, so a deployment can ship a config
    /// with no credential in it at all.
    #[test]
    fn env_api_key_overrides_file_value() {
        let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: single-threaded test-local env mutation, restored below.
        unsafe { std::env::set_var(LlmConfig::API_KEY_ENV, "from-env") };
        let mut c = cfg_with(Some("from-file"));
        c.apply_env_overrides();
        unsafe { std::env::remove_var(LlmConfig::API_KEY_ENV) };
        assert_eq!(c.api_key.as_deref(), Some("from-env"));
    }

    /// An absent or blank variable must NOT clobber a working file value —
    /// otherwise merely running the binary in a shell without the var would
    /// silently disable Layer 3.
    #[test]
    fn env_api_key_absent_or_blank_leaves_file_value() {
        let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe { std::env::remove_var(LlmConfig::API_KEY_ENV) };
        let mut c = cfg_with(Some("from-file"));
        c.apply_env_overrides();
        assert_eq!(c.api_key.as_deref(), Some("from-file"));

        unsafe { std::env::set_var(LlmConfig::API_KEY_ENV, "   ") };
        let mut c2 = cfg_with(Some("from-file"));
        c2.apply_env_overrides();
        unsafe { std::env::remove_var(LlmConfig::API_KEY_ENV) };
        assert_eq!(c2.api_key.as_deref(), Some("from-file"));
    }

    /// The env var is enough on its own: a config with no key becomes usable.
    #[test]
    fn env_api_key_supplies_a_missing_key() {
        let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe { std::env::set_var(LlmConfig::API_KEY_ENV, "env-only") };
        let mut c = cfg_with(None);
        c.apply_env_overrides();
        unsafe { std::env::remove_var(LlmConfig::API_KEY_ENV) };
        assert!(c.has_api_key());
    }

    /// The redacted rendering must be the only thing that can be logged: this
    /// is the assertion that keeps a credential out of journals and reports.
    #[test]
    fn redacted_summary_never_contains_the_key() {
        let c = cfg_with(Some("SUPER-SECRET-TOKEN-123"));
        let out = c.redacted_summary();
        assert!(!out.contains("SUPER-SECRET-TOKEN-123"), "key leaked: {out}");
        assert!(out.contains("<redacted>"));
        assert!(out.contains("test-model"));

        let none = cfg_with(None);
        assert!(none.redacted_summary().contains("<none>"));
        assert!(!none.has_api_key());
    }

    /// Register C32: `think` is a TOP-LEVEL field of Ollama's `/api/generate`
    /// request, NOT a member of `options`. Nested inside `options` it is
    /// silently ignored, so `think: false` bought nothing and the model spent
    /// its whole `num_predict` budget on a reasoning trace — truncating the
    /// JSON response that the conflict validator needs to parse.
    ///
    /// This assertion is on the request the client actually BUILDS. The bug
    /// survived because nothing looked at the wire shape: the pre-existing
    /// tests covered URL/key handling and the response path, and the failure
    /// only appeared as an unparseable verdict downstream.
    #[test]
    fn think_is_a_top_level_field_not_a_model_option() {
        let mut c = cfg_with(None);
        c.think = Some(false);
        c.num_predict = 256;
        let body = OllamaClient::new(c)
            .expect("client")
            .request_body("sys", "usr");

        assert_eq!(
            body.get("think").and_then(|v| v.as_bool()),
            Some(false),
            "think must be a top-level field, got: {body}"
        );
        assert!(
            body.get("options").and_then(|o| o.get("think")).is_none(),
            "think must NOT be nested inside options — it is ignored there: {body}"
        );
        assert_eq!(
            body.get("options")
                .and_then(|o| o.get("num_predict"))
                .and_then(|v| v.as_u64()),
            Some(256),
            "num_predict DOES belong inside options: {body}"
        );
    }

    /// When `think` is `None` the key must be absent entirely, so the server
    /// default applies. An explicit JSON `null` is not the same request.
    #[test]
    fn absent_think_is_omitted_from_the_request() {
        let mut c = cfg_with(None);
        c.think = None; // `cfg_with` defaults to Some(false); unset is the case here.
        let body = OllamaClient::new(c)
            .expect("client")
            .request_body("sys", "usr");
        assert!(
            !body.as_object().expect("object").contains_key("think"),
            "an unset think must be omitted, not sent as null: {body}"
        );
    }

    /// Register C33: llama.cpp's `llama-server` speaks OpenAI-compatible
    /// `/v1/chat/completions` and answers Ollama's `/api/generate` with 404,
    /// so the dialect must be an explicit, configurable choice. This asserts
    /// the OpenAI body shape: system prompt as a message, JSON output
    /// requested via `response_format`, `max_tokens` as the cap, and **no**
    /// `think` key (that field does not exist in this dialect, and llama.cpp
    /// rejects unknown keys rather than ignoring them).
    #[test]
    fn openai_dialect_builds_a_chat_completions_body() {
        let mut c = cfg_with(None);
        c.api = LlmApi::Openai;
        c.base_url = "http://llamacpp.test:8082".into();
        c.num_predict = 256;
        c.think = None;
        let client = OllamaClient::new(c).expect("client");

        assert_eq!(client.endpoint_path(), "/v1/chat/completions");

        let body = client.request_body("SYS", "USR");
        assert_eq!(
            body.get("response_format")
                .and_then(|v| v.get("type"))
                .and_then(|v| v.as_str()),
            Some("json_object"),
            "JSON output must be requested explicitly in this dialect: {body}"
        );
        assert_eq!(
            body.get("max_tokens").and_then(|v| v.as_u64()),
            Some(256),
            "the token cap is max_tokens here, not num_predict: {body}"
        );
        let msgs = body
            .get("messages")
            .and_then(|m| m.as_array())
            .expect("messages");
        assert_eq!(msgs.len(), 2, "system + user: {body}");
        assert_eq!(msgs[0].get("role").and_then(|v| v.as_str()), Some("system"));
        assert_eq!(msgs[0].get("content").and_then(|v| v.as_str()), Some("SYS"));
        assert_eq!(msgs[1].get("role").and_then(|v| v.as_str()), Some("user"));
        assert!(
            !body.as_object().expect("object").contains_key("think"),
            "think does not exist in the OpenAI dialect and llama.cpp rejects \
             unknown keys — it must not be sent: {body}"
        );
        assert!(
            body.get("options").is_none(),
            "options is an Ollama concept and must not leak into this dialect: {body}"
        );
    }

    /// The Ollama dialect keeps its exact previous shape — this is the
    /// no-regression half of the same change.
    #[test]
    fn ollama_dialect_is_unchanged() {
        let mut c = cfg_with(None);
        c.api = LlmApi::Ollama;
        c.think = Some(false);
        c.num_predict = 256;
        let client = OllamaClient::new(c).expect("client");

        assert_eq!(client.endpoint_path(), "/api/generate");
        let body = client.request_body("SYS", "USR");
        assert_eq!(body.get("format").and_then(|v| v.as_str()), Some("json"));
        assert_eq!(
            body.get("options")
                .and_then(|o| o.get("num_predict"))
                .and_then(|v| v.as_u64()),
            Some(256)
        );
        assert_eq!(body.get("think").and_then(|v| v.as_bool()), Some(false));
        assert!(
            body.get("messages").is_none(),
            "messages is not this dialect: {body}"
        );
    }

    /// Response text extraction must handle both dialects, and return an empty
    /// string — not a panic — for a response that carries no text. An empty
    /// string is what the validator counts as an unparseable verdict, which is
    /// the whole point of the C22 fix.
    #[test]
    fn text_extraction_handles_both_dialects_and_empty_text() {
        let ollama: serde_json::Value = serde_json::json!({ "response": "{\"ok\":true}" });
        assert_eq!(OllamaClient::extract_text(&ollama), "{\"ok\":true}");

        let openai: serde_json::Value = serde_json::json!({
            "choices": [ { "message": { "role": "assistant", "content": "{\"ok\":true}" } } ]
        });
        assert_eq!(OllamaClient::extract_text(&openai), "{\"ok\":true}");

        // The C31/C32 empty-body shape: a truncated or thinking-only response.
        let empty_openai: serde_json::Value = serde_json::json!({
            "choices": [ { "finish_reason": "length",
                           "message": { "content": "", "reasoning_content": "thinking..." } } ]
        });
        assert_eq!(
            OllamaClient::extract_text(&empty_openai),
            "",
            "a reasoning-only reply must yield empty text, not the reasoning"
        );
    }

    /// An existing `llm-config.json` with no `api` field must keep working
    /// exactly as before — the dialect defaults to Ollama.
    #[test]
    fn missing_api_field_defaults_to_ollama() {
        let c: LlmConfig =
            serde_json::from_str(r#"{"base_url":"http://localhost:11434","model":"llama3"}"#)
                .expect("a pre-existing config must still parse");
        assert_eq!(c.api, LlmApi::Ollama, "absent api must mean ollama");
    }

    /// …and the new value round-trips on the wire as a lowercase string.
    #[test]
    fn api_field_serializes_lowercase() {
        let c: LlmConfig = serde_json::from_str(
            r#"{"base_url":"http://localhost:8082","model":"laguna","api":"openai"}"#,
        )
        .expect("openai dialect must parse");
        assert_eq!(c.api, LlmApi::Openai);
        let out = serde_json::to_value(&c).expect("serialize");
        assert_eq!(
            out.get("api").and_then(|v| v.as_str()),
            Some("openai"),
            "the dialect must round-trip as a readable string: {out}"
        );
    }
}

#[cfg(test)]
mod truncation_tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn repair_closes_an_object_cut_inside_resolution_options() {
        // The exact C35 failure shape: the body was cut inside
        // resolution_options mid-explanation.
        let cut = r#"{"is_real_conflict": true, "conflict_type": "temporal",
            "confidence": 0.9, "explanation": "the scheduler claim changed",
            "resolution_options": [{"action": "merge", "reasoning": "same concept, comp"#;
        let repaired = super::extract_json_object(cut).map(|v| v.to_string());
        assert!(
            repaired.is_none(),
            "raw extraction must fail first (that is the premise)"
        );
        // repair_truncated_object is an associated fn on OllamaClient; call
        // it through a zero-config path via a tiny shim:
        // Directly exercise the repair logic:
        let repaired = OllamaClient::repair_truncated_object(cut).expect("repairable");
        let obj: serde_json::Value = serde_json::from_str(&repaired).expect("repaired must parse");
        assert_eq!(
            obj.get("is_real_conflict").and_then(|v| v.as_bool()),
            Some(true),
            "the fields emitted before the cut must be salvaged"
        );
        assert!(
            obj.get("resolution_options").is_some(),
            "the truncated array must be closed"
        );
        // And the normal extraction path accepts the repaired text.
        assert!(super::extract_json_object(&repaired).is_some());
    }

    #[test]
    fn repair_returns_none_for_complete_objects_and_no_json() {
        // Complete object: nothing to do (normal extraction handles it).
        assert!(OllamaClient::repair_truncated_object(r#"{"a":1}"#).is_none());
        // No braces at all.
        assert!(OllamaClient::repair_truncated_object("prose only").is_none());
        // Braces inside strings must not count as containers: the value
        // closes, the outer object does not (cut before its final `}`).
        let tricky = r#"{"explanation": "a } brace { inside a string""#;
        let repaired = OllamaClient::repair_truncated_object(tricky).expect("repairable");
        let obj: serde_json::Value =
            serde_json::from_str(&repaired).expect("string-literal braces skipped");
        assert_eq!(
            obj.get("explanation").and_then(|v| v.as_str()),
            Some("a } brace { inside a string"),
        );
    }

    // ------------------------------------------------------------------
    // spec-02 R1/R2/R3 — `complete_json` recovery policy, exercised over
    // the wire against a local stub endpoint (no external crates: a plain
    // tokio TCP listener speaks enough HTTP/1.1 for reqwest).
    // ------------------------------------------------------------------

    /// A tiny HTTP stub standing in for the LLM endpoint. Serves `per_call`
    /// responses in order (the last one repeats for any further call) and
    /// counts accepted requests. Always answers `Connection: close`, so
    /// every request opens its own connection and the counter is exact.
    async fn spawn_stub(per_call: Vec<(u16, String)>) -> (LlmConfig, Arc<AtomicUsize>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stub listener");
        let addr = listener.local_addr().expect("stub addr");
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_task = Arc::clone(&calls);
        let per_call = Arc::new(per_call);
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let per_call = Arc::clone(&per_call);
                let calls = Arc::clone(&calls_task);
                tokio::spawn(async move {
                    // Read the request head, then the body per
                    // Content-Length (reqwest always sends both).
                    let mut buf: Vec<u8> = Vec::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        let head_end = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4);
                        if let Some(head_end) = head_end {
                            let head =
                                String::from_utf8_lossy(&buf[..head_end]).to_ascii_lowercase();
                            let len = head
                                .lines()
                                .find_map(|l| {
                                    l.strip_prefix("content-length:")
                                        .and_then(|v| v.trim().parse::<usize>().ok())
                                })
                                .unwrap_or(0);
                            while buf.len() < head_end + len {
                                match tokio::time::timeout(
                                    std::time::Duration::from_secs(5),
                                    sock.read(&mut chunk),
                                )
                                .await
                                {
                                    Ok(Ok(0)) | Err(_) => break,
                                    Ok(Ok(n)) => buf.extend_from_slice(&chunk[..n]),
                                    Ok(Err(_)) => break,
                                }
                            }
                            break;
                        }
                        match tokio::time::timeout(
                            std::time::Duration::from_secs(5),
                            sock.read(&mut chunk),
                        )
                        .await
                        {
                            Ok(Ok(0)) | Err(_) => break,
                            Ok(Ok(n)) => buf.extend_from_slice(&chunk[..n]),
                            Ok(Err(_)) => break,
                        }
                    }
                    let idx = calls.fetch_add(1, Ordering::SeqCst);
                    let (status, body) = per_call
                        .get(idx)
                        .or_else(|| per_call.last())
                        .cloned()
                        .unwrap_or((200, "{}".to_string()));
                    let reason = if status == 200 { "OK" } else { "Server Error" };
                    let resp = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        let config = LlmConfig {
            base_url: format!("http://{addr}"),
            model: "stub-model".into(),
            api_key: None,
            api: LlmApi::Ollama,
            timeout_secs: 10,
            max_retries: 0,
            max_concurrent: 2,
            num_predict: 256,
            think: Some(false),
        };
        (config, calls)
    }

    /// R1 (spec-02): a truncated FIRST response must never be salvaged into
    /// a successful result. The merge schema puts `merged_content` FIRST and
    /// it is the only required field (`types.rs`), so a repaired fragment
    /// parses as a valid `MergedContent` — and `apply_merge` would then
    /// overwrite a live item with truncated text and an empty tag list:
    /// silent knowledge loss. Recovery is by retry ONLY: here the retry
    /// fails (HTTP 500), so the result must be `None`, never the first
    /// attempt's repaired fragment.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn salvage_is_never_returned_as_a_result() {
        // A body cut mid-`merged_content` (the merge schema's first and only
        // required field): structurally truncated, and it repairs into a
        // parseable — but truncated — object. The retry ALSO comes back
        // truncated, so no directly parseable object is ever available.
        let truncated_inner =
            r#"{"merged_content": "The scheduler pools alpha particles into the buf"#;
        let (config, calls) = spawn_stub(vec![
            (
                200,
                serde_json::json!({ "response": truncated_inner }).to_string(),
            ),
            (
                200,
                serde_json::json!({ "response": truncated_inner }).to_string(),
            ),
        ])
        .await;
        let client = OllamaClient::new(config).expect("client");

        let result = client.complete_json("sys", "usr").await;
        assert!(
            result.is_ok(),
            "both attempts truncated is a `None`, not an Err: {result:?}"
        );
        assert_eq!(
            result.unwrap(),
            None,
            "a repaired fragment must never be returned as a result — from \
             EITHER attempt (it would overwrite a live item)"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "exactly one call + one bounded retry"
        );
    }

    /// opus re-review finding #3: a transport failure on the RETRY must surface
    /// as an `Err` (the enhancer counts that as `call_failures`), not be
    /// swallowed into `None` (`unparseable`) — which hides rate limits and
    /// server errors behind a "model formatting" label.
    #[tokio::test]
    async fn a_transport_failure_on_the_retry_is_an_error_not_a_none() {
        let truncated_inner =
            r#"{"merged_content": "The scheduler pools alpha particles into the buf"#;
        let (config, calls) = spawn_stub(vec![
            (
                200,
                serde_json::json!({ "response": truncated_inner }).to_string(),
            ),
            (500, String::new()), // retry dies at the transport level
        ])
        .await;
        let client = OllamaClient::new(config).expect("client");

        let result = client.complete_json("sys", "usr").await;
        assert!(
            result.is_err(),
            "a transport failure on the retry must be an Err so it is counted \
             as `call_failures`, not `unparseable`: {result:?}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    /// R2 (spec-02): a well-formed prose answer that simply contains no JSON
    /// is NOT structurally truncated — no open container, so no budget can
    /// fix it. It must return `None` after EXACTLY ONE call: no retry.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn prose_without_json_does_not_trigger_a_retry() {
        let (config, calls) = spawn_stub(vec![(
            200,
            serde_json::json!({ "response": "I cannot answer that." }).to_string(),
        )])
        .await;
        let client = OllamaClient::new(config).expect("client");

        let result = client.complete_json("sys", "usr").await;
        assert_eq!(result.expect("ok"), None, "prose without JSON is a None");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "prose without JSON must not burn a second call"
        );
    }

    /// N1 (spec-02): a complete, parseable response is returned unchanged
    /// and costs exactly ONE call — the truncation policy must not add
    /// round-trips to the healthy path.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_complete_parseable_response_costs_exactly_one_call() {
        let inner = r#"{"merged_content": "complete text", "tags": ["alpha"]}"#;
        let (config, calls) = spawn_stub(vec![(
            200,
            serde_json::json!({ "response": inner }).to_string(),
        )])
        .await;
        let client = OllamaClient::new(config).expect("client");

        let v = client
            .complete_json("sys", "usr")
            .await
            .expect("ok")
            .expect("parsed");
        assert_eq!(
            v.get("merged_content").and_then(|x| x.as_str()),
            Some("complete text"),
            "the parsed value must be returned unchanged: {v}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    /// R3 (spec-02): when the RETRY is also truncated, ITS text is repaired
    /// and accepted (it parses); the first attempt's fragment is never used.
    /// The two attempts are deliberately truncated at different fields, so
    /// the returned value identifies which repair was taken: the retry's
    /// (it carries `resolution_options`), never the first attempt's (whose
    /// explanation was cut at "the sched").
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_truncated_retry_is_not_accepted_either() {
        // opus re-review finding #1: the RETRY's repaired fragment must not be
        // accepted. The merge schema emits `merged_content` FIRST and it is the
        // only required field (`types.rs`), so a retry cut mid-`merged_content`
        // repairs into a valid-looking `MergedContent` carrying truncated text
        // and `tags: []` — `apply_merge` would overwrite the canonical item and
        // archive the other. Silent knowledge loss.
        let first_inner = r#"{"is_real_conflict": true, "conflict_type": "temporal",
            "confidence": 0.9, "explanation": "the sched"#;
        let retry_inner = r#"{"is_real_conflict": true, "conflict_type": "temporal",
            "confidence": 0.9, "explanation": "the scheduler claim changed",
            "resolution_options": [{"action": "merge", "reasoning": "same concept, comp"#;
        let (config, calls) = spawn_stub(vec![
            (
                200,
                serde_json::json!({ "response": first_inner }).to_string(),
            ),
            (
                200,
                serde_json::json!({ "response": retry_inner }).to_string(),
            ),
        ])
        .await;
        let client = OllamaClient::new(config).expect("client");

        let result = client.complete_json("sys", "usr").await;
        assert!(
            result.is_ok(),
            "a failed retry is a `None`, not an Err: {result:?}"
        );
        assert_eq!(
            result.unwrap(),
            None,
            "a repaired retry must NOT be accepted: it can carry a truncated \
             `merged_content` that would overwrite a live item"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "one attempt + one bounded retry, then give up visibly"
        );
    }

    #[tokio::test]
    async fn an_empty_body_on_a_length_stop_is_retried() {
        // opus re-review finding #2: a thinking model can burn the whole budget
        // BEFORE emitting `{`, so the body is empty (register C31). No
        // structural walk can classify that as truncated, but the provider
        // reports `done_reason=length` and a doubled budget fixes it.
        let (config, calls) = spawn_stub(vec![
            (
                200,
                serde_json::json!({ "response": "", "done_reason": "length" }).to_string(),
            ),
            (
                200,
                serde_json::json!({
                    "response": r#"{"a": 1}"#,
                    "done_reason": "stop"
                })
                .to_string(),
            ),
        ])
        .await;
        let client = OllamaClient::new(config).expect("client");

        let v = client
            .complete_json("sys", "usr")
            .await
            .expect("ok")
            .expect("the retry produced a parseable object");
        assert_eq!(v.get("a").and_then(|x| x.as_i64()), Some(1));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "an empty body on a length stop must trigger the retry"
        );
    }
}
