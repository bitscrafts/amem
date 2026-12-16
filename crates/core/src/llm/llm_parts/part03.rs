impl OllamaClient {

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
