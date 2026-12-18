//! DEF-052 (spec-35): the LLM enhancer obeys a call budget and a wall-clock deadline.
//! A local TCP mock stands in for the LLM endpoint: it answers every request with a 200 whose
//! content is not a parseable plan, so one logical call == one HTTP request (no retries) and
//! the request count is a faithful measure of calls made.
#![cfg(feature = "llm")]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use agent_memory_core::llm::LlmConfig;
use agent_memory_core::llm::validator::{ConsolidationEnhancer, LlmEnhancer};
use agent_memory_core::types::{MemoryItem, MemoryScope, Metadata};
use chrono::Utc;

fn mock_server() -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits2 = Arc::clone(&hits);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut s = match stream {
                Ok(s) => s,
                Err(_) => continue,
            };
            hits2.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 65536];
            let _ = s.set_read_timeout(Some(std::time::Duration::from_millis(200)));
            // read headers + as much body as available
            let _ = s.read(&mut buf);
            let body =
                r#"{"message":{"role":"assistant","content":"not a parseable plan"},"done":true}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = s.write_all(resp.as_bytes());
            let _ = s.flush();
        }
    });
    (format!("http://{addr}"), hits)
}

fn enhancer(base_url: &str) -> LlmEnhancer {
    let cfg: LlmConfig = serde_json::from_value(serde_json::json!({
        "base_url": base_url,
        "model": "mock",
        "api_key": null,
        "max_retries": 0,
        "max_concurrent": 2,
        "timeout_secs": 5
    }))
    .expect("valid LlmConfig");
    LlmEnhancer::new(cfg).expect("enhancer")
}

fn item(key: &str, content: &str) -> MemoryItem {
    MemoryItem {
        key: key.to_string(),
        content: content.to_string(),
        metadata: Metadata {
            topic: "t".to_string(),
            related_topics: vec![],
            tags: vec![],
            scope: MemoryScope::Topic("t".to_string()),
            timestamp: Utc::now(),
            importance: 0.5,
        },
    }
}

fn pairs(n: usize) -> Vec<(MemoryItem, MemoryItem)> {
    (0..n)
        .map(|i| {
            (
                item(&format!("a{i}"), "service alpha listens on port 8080"),
                item(&format!("b{i}"), "service alpha listens on port 9090"),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn llm_call_budget_stops_new_calls_and_reports_skipped() {
    let (url, hits) = mock_server();
    let enh = enhancer(&url);
    enh.set_budget(Some(2), None);
    let out = enh.validate_conflicts(&pairs(5)).await;
    assert_eq!(
        hits.load(Ordering::SeqCst),
        2,
        "exactly two HTTP calls allowed"
    );
    assert_eq!(enh.calls_made(), 2);
    assert_eq!(
        enh.skipped_llm_calls(),
        3,
        "three candidate pairs skipped by the budget"
    );
    assert_eq!(
        out.pairs_sent, 5,
        "skipped pairs are still reported as sent candidates"
    );
    assert_eq!(out.call_failures, 0, "a budget skip is not a call failure");
    assert!(!enh.deadline_hit());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn zero_call_budget_makes_no_llm_call_and_still_completes() {
    let (url, hits) = mock_server();
    let enh = enhancer(&url);
    enh.set_budget(Some(0), None);
    let out = enh.validate_conflicts(&pairs(4)).await;
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "zero budget: no HTTP request at all"
    );
    assert_eq!(enh.calls_made(), 0);
    assert_eq!(enh.skipped_llm_calls(), 4);
    assert_eq!(out.pairs_sent, 4);
    assert_eq!(out.call_failures, 0);
    // synthesise_merge is also refused by the same budget (no call, no failure surface).
    let merged = enh
        .synthesise_merge(&item("x", "a"), &item("y", "b"), "reason")
        .await;
    assert!(merged.is_none());
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    assert_eq!(enh.skipped_llm_calls(), 5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wall_clock_deadline_stops_further_llm_calls() {
    let (url, hits) = mock_server();
    let enh = enhancer(&url);
    enh.set_budget(None, Some(0));
    let out = enh.validate_conflicts(&pairs(3)).await;
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    assert_eq!(enh.calls_made(), 0);
    assert_eq!(enh.skipped_llm_calls(), 3);
    assert!(enh.deadline_hit(), "deadline of 0 s is immediately over");
    assert_eq!(out.call_failures, 0);
    // Control: without a budget or deadline the same call does reach the endpoint once (and
    // the unparseable body is an unparseable verdict, not a skip).
    let enh2 = enhancer(&url);
    let out2 = enh2.validate_conflicts(&pairs(1)).await;
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(enh2.calls_made(), 1);
    assert_eq!(enh2.skipped_llm_calls(), 0);
    assert!(!enh2.deadline_hit());
    assert_eq!(out2.unparseable + out2.call_failures, 1);
}
