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
