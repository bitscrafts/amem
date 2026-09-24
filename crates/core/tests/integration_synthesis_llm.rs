//! Part B integration tests for spec-07 memory synthesis (register C39
//! stage 6): `AgentMemory::consolidate`'s `synthesise` wiring (R15) against
//! the real [`agent_memory_core::llm::validator::LlmEnhancer`] — i.e.
//! `LlmEnhancer as ClusterSynthesiser` (R13) exercised end to end through an
//! in-process HTTP stub, the same approach `integration_inbox.rs` uses for
//! `ConsolidationEnhancer`.
//!
//! The corpus in every test here is deliberately conflict-free (no negation
//! cues at all — `crate::conflict::ConflictDetector::detect` requires one
//! within the shared-concept window, so a corpus without any never produces
//! a candidate pair), so the stub is asked ONLY for the synthesis call this
//! file is testing, never for a Layer 3 conflict verdict.

#![cfg(feature = "llm")]

mod test_support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::consolidate::ConsolidateOptions;
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::error::Error;
use agent_memory_core::llm::LlmConfig;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::types::{MemoryScope, Metadata};
use chrono::Utc;

async fn make_memory(name: &str) -> AgentMemory {
    let cfg = MemoryConfig {
        data_dir: test_support::tmp_workspace(name),
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    AgentMemory::new(cfg, Box::new(MockEmbedder::new(8)))
        .await
        .expect("memory")
}

fn meta(topic: &str) -> Metadata {
    Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp: Utc::now(),
        importance: 0.5,
    }
}

/// A word-like token (letters only, no negation cues) so `graph::
/// extract_concepts`'s shape filter never drops it and it clears the
/// length >= 4 gate.
fn word(i: usize) -> String {
    const LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
    let mut n = i;
    let mut s = String::new();
    loop {
        s.push(LETTERS[n % 26] as char);
        n /= 26;
        if n == 0 {
            break;
        }
    }
    format!("{s}word")
}

/// Store a 3-member depth-0 cluster in `topic` sharing `concept`, negation-
/// and near-duplicate-free (each member's filler token is unique), and
/// return the member keys in the order `select_clusters` will sort them
/// (lexical key order).
async fn store_cluster(memory: &AgentMemory, topic: &str, concept: &str) -> Vec<String> {
    let mut keys = Vec::new();
    for i in 0..3 {
        let key = format!("{topic}/m{i}");
        let content = format!("{concept} {} unrelated filler", word(1000 + i));
        memory
            .store_insight(&key, &content, meta(topic))
            .await
            .expect("store fact");
        keys.push(key);
    }
    keys
}

/// A local HTTP stub answering every LLM call with `body` (Ollama dialect:
/// `{"response": <body>}`) and counting accepted requests. Same drain-then-
/// answer approach as `integration_inbox.rs`'s `spawn_plan_stub`.
async fn spawn_stub(body: String) -> (LlmConfig, Arc<AtomicUsize>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind stub listener");
    let addr = listener.local_addr().expect("stub addr");
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_task = Arc::clone(&calls);
    let wire_body = serde_json::json!({ "response": body }).to_string();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let calls = Arc::clone(&calls_task);
            let wire_body = wire_body.clone();
            tokio::spawn(async move {
                let mut buf: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let head_end = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4);
                    if let Some(head_end) = head_end {
                        let head = String::from_utf8_lossy(&buf[..head_end]).to_ascii_lowercase();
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
                calls.fetch_add(1, Ordering::SeqCst);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                    wire_body.len(),
                    wire_body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    let config = LlmConfig {
        base_url: format!("http://{addr}"),
        model: "stub-model".to_string(),
        api_key: None,
        api: agent_memory_core::llm::LlmApi::Ollama,
        timeout_secs: 10,
        max_retries: 0,
        max_concurrent: 2,
        num_predict: 256,
        think: Some(false),
    };
    (config, calls)
}

// ---------------------------------------------------------------------------
// R15 — synthesise: true without a usable LLM is a config error
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn synthesis_without_an_llm_is_a_config_error() {
    let memory = make_memory("synth-llm-noconfig").await;
    let keys = store_cluster(&memory, "noconfig", "noconfigconcept").await;
    memory.flush().await.expect("flush");

    let before = memory.store_stats().await.expect("stats").live_items;

    let err = memory
        .consolidate(ConsolidateOptions {
            synthesise: true,
            disable_llm: true,
            ..Default::default()
        })
        .await
        .expect_err("must be a config error");
    assert!(
        matches!(err, Error::InvalidConfig(_)),
        "expected InvalidConfig, got {err:?}"
    );

    let after = memory.store_stats().await.expect("stats").live_items;
    assert_eq!(
        before, after,
        "the store must be untouched: no step ran before the config check"
    );
    for key in &keys {
        assert!(
            memory.get_item(key).await.expect("get_item").is_some(),
            "{key} must still be live — nothing ran"
        );
    }
}

// ---------------------------------------------------------------------------
// R13/R15 — a real synthesis draft, through the LLM, lands in the report
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consolidate_writes_a_synthesis_through_the_llm() {
    let memory = make_memory("synth-llm-writes").await;
    let keys = store_cluster(&memory, "llmwrite", "llmwriteconcept").await;
    memory.flush().await.expect("flush");

    let cites = serde_json::to_string(&keys).expect("serialize cites");
    let body = format!(
        r#"{{"pattern": true, "synthesis": "This synthesis reports the shared generalisation the cited items jointly support, observed consistently across every member of this cluster.", "cites": {cites}}}"#
    );
    let (config, calls) = spawn_stub(body).await;

    let report = memory
        .consolidate(ConsolidateOptions {
            synthesise: true,
            llm_config: Some(config),
            ..Default::default()
        })
        .await
        .expect("consolidate");

    assert_eq!(report.synthesis.written, 1, "report: {report:?}");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "exactly one LLM call for the one cluster"
    );
    assert!(
        report.llm_calls_made >= 1,
        "llm_calls_made must reflect the synthesis call: {report:?}"
    );
}

// ---------------------------------------------------------------------------
// R13/R15 — an unparseable reply fails the run
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stub_returning_garbage_fails_the_run() {
    let memory = make_memory("synth-llm-garbage").await;
    store_cluster(&memory, "garbage", "garbageconcept").await;
    memory.flush().await.expect("flush");

    let (config, _calls) = spawn_stub(r#"{"x": 1}"#.to_string()).await;

    let err = memory
        .consolidate(ConsolidateOptions {
            synthesise: true,
            llm_config: Some(config),
            ..Default::default()
        })
        .await
        .expect_err("must fail: attempted 1, wrote 0");
    match err {
        Error::SynthesisFailed { attempted, detail } => {
            assert_eq!(attempted, 1, "detail: {detail}");
            assert!(detail.contains("unparseable=1"), "detail: {detail}");
        }
        other => panic!("expected SynthesisFailed, got {other:?}"),
    }
}
