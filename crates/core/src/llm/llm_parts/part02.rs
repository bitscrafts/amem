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
}
