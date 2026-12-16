//! LLM client refusal: a 402 (or a quota-worded 429) aborts at once with the provider's body in
//! the error, without retrying or sleeping.

/// F08: a 402 (or a quota-worded 429) aborts immediately with the provider's body in the error —
/// it must not be retried, and "payment past due" must reach the caller/log instead of "HTTP 402".
#[tokio::test]
async fn llm_payment_refusal_aborts_with_the_body() {
    use agent_memory_core::llm::{LlmApi, LlmConfig, OllamaClient};
    use std::io::{Read as _, Write as _};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let count = std::sync::Arc::new(AtomicUsize::new(0));
    let count_thread = count.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { break };
            count_thread.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 8192];
            let _ = s.read(&mut buf);
            let body =
                r#"{"error":{"message":"payment past due - update your billing at ollama.com"}}"#;
            let resp = format!(
                "HTTP/1.1 402 Payment Required\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = s.write_all(resp.as_bytes());
        }
    });

    let cfg = LlmConfig {
        base_url: format!("http://{addr}"),
        model: "test-model".into(),
        api_key: None,
        api: LlmApi::Ollama,
        timeout_secs: 5,
        max_retries: 3,
        max_concurrent: 1,
        num_predict: 16,
        think: Some(false),
    };
    let client = OllamaClient::new(cfg).expect("client");
    let started = std::time::Instant::now();
    let err = client
        .complete("system", "user")
        .await
        .expect_err("402 must be an error");
    let msg = err.to_string();
    assert!(msg.contains("402"), "status in the error: {msg}");
    assert!(
        msg.contains("payment past due"),
        "body snippet in the error: {msg}"
    );
    assert_eq!(
        count.load(Ordering::SeqCst),
        1,
        "must not retry a payment refusal"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "no backoff sleep on a payment refusal"
    );
}
