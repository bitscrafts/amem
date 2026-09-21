//! Optional LLM integration for Layer 3 conflict validation in
//! `consolidate.rs`.

// The crate-wide Error enum has a large variant (redb::TransactionError).
// Fixing requires boxing in error.rs — deferred to a cross-cutting clean-up.
#![allow(clippy::result_large_err)]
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

/// Configuration for the Ollama LLM client used by Layer 3 conflict
/// validation.
///
/// Loaded from `<data_dir>/llm-config.json` at [`crate::memory::AgentMemory`]
/// construction time when that file exists; otherwise the field
/// `AgentMemory::llm_config` remains `None` and Layer 3 is inactive.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmConfig {
    /// Base URL of the Ollama server, e.g. `"http://localhost:11434"`.
    /// Cloud endpoints are also supported — see `api_key`.
    pub base_url: String,

    /// Ollama model tag, e.g. `"llama3"` or `"mistral"`.
    pub model: String,

    /// Optional Bearer token for cloud/authenticated Ollama endpoints.
    /// `None` for unauthenticated local deployments.
    pub api_key: Option<String>,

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
        let mut config: Self = serde_json::from_slice(&bytes)
            .map_err(crate::error::Error::Json)?;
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
        self.api_key.as_deref().is_some_and(|k| !k.trim().is_empty())
    }

    /// Redacted rendering for logs and diagnostics: never let the key itself
    /// reach a log line, an error message or a report.
    pub fn redacted_summary(&self) -> String {
        let key = match self.api_key.as_deref() {
            Some(k) if !k.trim().is_empty() => "<redacted>",
            _ => "<none>",
        };
        format!(
            "base_url={} model={} api_key={key} num_predict={} think={:?}",
            self.base_url, self.model, self.num_predict, self.think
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

    /// Build the request body for Ollama's `/api/generate`.
    ///
    /// Extracted so the wire shape is testable without a network call —
    /// this bug was invisible precisely because nothing asserted on the
    /// request the client actually sends.
    ///
    /// **`num_predict` belongs INSIDE `options` (a model option), but `think`
    /// is a TOP-LEVEL request field.** Passing `think` nested inside `options`
    /// is silently ignored: the server neither rejects nor honours it, so a
    /// caller asking for `think: false` got chain-of-thought anyway. Measured
    /// on `nemotron-3-nano:30b-cloud` (register C32), prompt "Reply with
    /// exactly: OK":
    ///
    /// ```text
    ///   think nested in options : eval=220 tokens, thinking=969 chars, response="OK"
    ///   think at top level      : eval=2   tokens, thinking=0   chars, response="OK"
    /// ```
    ///
    /// The reasoning trace consumed the whole `num_predict` budget, so a real
    /// (much longer) conflict prompt came back truncated mid-JSON — which the
    /// validator could only report as an unparseable verdict, and which the
    /// C22 fix then surfaced as `validation_unparseable`.
    ///
    /// `think` is omitted entirely when `None`, so the server default applies
    /// (an explicit JSON `null` is not the same as an absent key).
    fn request_body(&self, system: &str, user: &str) -> serde_json::Value {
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

    /// Send `system` + `user` to Ollama's `/api/generate` endpoint and
    /// return the response text.
    ///
    /// Retries up to `config.max_retries` times on HTTP 429 or 5xx responses.
    /// Returns an error if all retries are exhausted or a non-retryable error
    /// occurs.
    pub async fn complete(&self, system: &str, user: &str) -> crate::error::Result<String> {
        let url = format!("{}/api/generate", self.config.base_url.trim_end_matches('/'));
        let body = self.request_body(system, user);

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
                        tokio::time::sleep(std::time::Duration::from_millis(
                            500 * (1 << attempt),
                        ))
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
                        let text = json
                            .get("response")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        return Ok(text);
                    }
                    // Retryable: 429 Too Many Requests or any 5xx.
                    if (status.as_u16() == 429 || status.is_server_error())
                        && attempt < self.config.max_retries
                    {
                        last_err = Some(format!("HTTP {status}"));
                        tokio::time::sleep(std::time::Duration::from_millis(
                            500 * (1 << attempt),
                        ))
                        .await;
                        continue;
                    }
                    return Err(crate::error::Error::LlmClient(format!("HTTP {status}")));
                }
            }
        }

        Err(crate::error::Error::LlmClient(
            last_err.unwrap_or_else(|| "unknown error".into()),
        ))
    }

    /// Like [`complete`][Self::complete] but parses the response text as JSON.
    ///
    /// Uses a two-attempt extraction strategy to handle models that wrap the
    /// JSON object in surrounding prose:
    ///
    /// 1. Try to parse the full response text directly.
    /// 2. If that fails, locate the outermost `{` … `}` span and parse that
    ///    substring.  Handles responses like `"Here is the result:\n{...}"`.
    ///
    /// Returns `None` if both attempts fail (the caller treats this as an LLM
    /// formatting failure and skips the pair — graceful degradation).
    pub async fn complete_json(
        &self,
        system: &str,
        user: &str,
    ) -> crate::error::Result<Option<serde_json::Value>> {
        let text = self.complete(system, user).await?;
        Ok(extract_json_object(&text))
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
    let end   = text.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<serde_json::Value>(&text[start..=end]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_with(key: Option<&str>) -> LlmConfig {
        LlmConfig {
            base_url: "https://ollama.com".into(),
            model: "test-model".into(),
            api_key: key.map(|s| s.to_string()),
            timeout_secs: 60,
            max_retries: 3,
            max_concurrent: 2,
            num_predict: 256,
            think: Some(false),
        }
    }

    /// The variable must override the file, so a deployment can ship a config
    /// with no credential in it at all.
    #[test]
    fn env_api_key_overrides_file_value() {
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
}
