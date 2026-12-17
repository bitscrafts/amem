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

/// Config-file API key override (`amem.json` `llm.api_key`); the environment variable keeps
/// precedence, and when neither is set the `llm-config.json` key stays.
static API_KEY_OVERRIDE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Set the config-file API key (call once at startup, before any `LlmConfig` is loaded).
pub fn set_api_key_override(key: Option<String>) {
    if let Some(k) = key
        && !k.trim().is_empty()
    {
        let _ = API_KEY_OVERRIDE.set(k.trim().to_string());
    }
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
                return;
            }
        }
        if let Some(k) = API_KEY_OVERRIDE.get() {
            self.api_key = Some(k.clone());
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
