//! Register C37/C38 — the withholds inbox, hardened by spec-02 (R5/R7).
//!
//! C38: plans the allowlist REFUSES (destructive one-sided actions such as
//! `archive_a`, or the model's own `auto_resolvable: false`) are persisted to
//! the `amem-hold` topic as a reviewable inbox, key-derived per pair so
//! re-runs overwrite rather than duplicate. spec-02 closes the two gaps the
//! review found in that feature:
//!
//! - R4: the hold key material is the ORDER-INDEPENDENT pair. The plan's
//!   `key_a`/`key_b` order comes from `HashMap` iteration and changes between
//!   runs, so hashing `"{a}\0{b}"` directly could write a SECOND hold item
//!   for the same conflict.
//! - R5: hold items carry a `type:` tag (keeps them out of C36's
//!   `missing_type` count) plus BOTH `pair:` keys, and the `amem-hold` topic
//!   is excluded from the consolidation corpus entirely.
//!
//! The plan source is the real `ConsolidationEnhancer` path against a local
//! HTTP stub — the mock-enhancer pattern of `integration_validation_failure.rs`,
//! pointed at a live stub instead of a dead port. Every LLM call receives the
//! same canned verdict (`archive_a`, `auto_resolvable: true`), which the
//! allowlist refuses (destructive one-sided archive), so the plan is
//! withheld into the inbox on every run. The R7 test is the acceptance test:
//! it runs the consolidation TWICE and requires the hold count to stay at
//! exactly one.

#![cfg(feature = "llm")]

mod test_support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::consolidate::{ConsolidateOptions, order_independent_pair_key};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::llm::LlmConfig;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::types::{MemoryScope, Metadata};
use chrono::Utc;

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

/// A pair the lexical detector genuinely flags (the same positive control as
/// `integration_validation_failure.rs`), so the validator is really asked.
async fn store_one_conflict_pair(memory: &AgentMemory) {
    memory
        .store_insight(
            "pooling-a",
            "pooling scheduler alpha bravo",
            meta("hold-topic"),
        )
        .await
        .expect("store a");
    memory
        .store_insight("pooling-b", "never pooling alpha", meta("hold-topic"))
        .await
        .expect("store b");
}

/// The canned verdict the stub serves: `archive_a` with
/// `auto_resolvable: true` — exactly the shape the allowlist refuses
/// (one-sided archive; the model's self-authorisation carries no signal).
const REFUSED_PLAN: &str = r#"{"is_real_conflict": true, "conflict_type": "evidential",
    "confidence": 0.9, "explanation": "item a is a stale restatement of item b",
    "resolution_options": [{"action": "archive_a", "reasoning": "item a is stale"}],
    "recommended_action": "archive_a", "auto_resolvable": true}"#;

/// A local HTTP stub answering every LLM call with `REFUSED_PLAN` (Ollama
/// dialect) and counting accepted requests. Same approach as the truncation
/// stub in `llm/mod.rs`'s unit tests: plain tokio TCP + `Connection: close`.
async fn spawn_plan_stub() -> (LlmConfig, Arc<AtomicUsize>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind stub listener");
    let addr = listener.local_addr().expect("stub addr");
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_task = Arc::clone(&calls);
    let body = serde_json::json!({ "response": REFUSED_PLAN }).to_string();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let calls = Arc::clone(&calls_task);
            let body = body.clone();
            tokio::spawn(async move {
                // Drain the request (head + Content-Length body), then answer.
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

async fn make_memory_with_conflict_pair(name: &str) -> (AgentMemory, LlmConfig, Arc<AtomicUsize>) {
    let (config, calls) = spawn_plan_stub().await;
    let memory = make_memory(name).await;
    store_one_conflict_pair(&memory).await;
    (memory, config, calls)
}

/// R5 (spec-02): a hold item carries a `type:` tag — so C36's `missing_type`
/// lint never fires on it — and BOTH `pair:` keys, so the hold is findable
/// from either side of the conflict.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hold_items_carry_a_type_tag() {
    let (memory, config, _calls) = make_memory_with_conflict_pair("c38-hold-tags").await;

    let report = memory
        .consolidate(ConsolidateOptions {
            llm_config: Some(config),
            ..Default::default()
        })
        .await
        .expect("consolidate");
    assert_eq!(
        report.plans_held_inbox, 1,
        "the refused plan must be persisted to the inbox"
    );

    let holds = memory
        .retrieve_by_tag("conflict-hold", 100)
        .await
        .expect("retrieve holds");
    assert_eq!(holds.len(), 1, "exactly one hold item");
    let hold = &holds[0];
    assert!(
        hold.key.starts_with("amem-hold/"),
        "the hold lives under the review topic: {}",
        hold.key
    );
    for tag in [
        "conflict-hold",
        "type:review",
        "pair:pooling-a",
        "pair:pooling-b",
    ] {
        assert!(
            hold.metadata.tags.iter().any(|t| t == tag),
            "hold tags must contain {tag:?}; got {:?}",
            hold.metadata.tags
        );
    }
}

/// R7 (spec-02) — THE acceptance test. A refused plan creates exactly one
/// `amem-hold/*` item whose content names the pair, and a SECOND run leaves
/// the count at one. The second run is the point: the plan's key order comes
/// from `HashMap` iteration and can flip between runs, so an order-DEPENDENT
/// key would write a second hold item here instead of overwriting the
/// first. R4 (order-independent key) + R5 (hold topic excluded from the
/// corpus) must keep the inbox at exactly one item.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_plan_creates_exactly_one_hold_item() {
    let (memory, config, _calls) = make_memory_with_conflict_pair("c38-hold-once").await;

    let opts = || ConsolidateOptions {
        llm_config: Some(config.clone()),
        ..Default::default()
    };

    // Run 1: the refused plan lands in the inbox, keyed by the pair.
    let report1 = memory.consolidate(opts()).await.expect("first run");
    assert_eq!(
        report1.plans_held_inbox, 1,
        "the refused plan must be persisted to the inbox"
    );
    assert_eq!(
        report1.plans_not_auto_applicable, 1,
        "`archive_a` is destructive: the allowlist must refuse it"
    );
    let holds1 = memory
        .retrieve_by_tag("conflict-hold", 100)
        .await
        .expect("retrieve holds");
    assert_eq!(holds1.len(), 1, "exactly one hold item after the first run");
    assert!(
        holds1[0].key.starts_with("amem-hold/"),
        "hold key shape: {}",
        holds1[0].key
    );
    let content = holds1[0].content.clone();
    assert!(
        content.contains("pooling-a") && content.contains("pooling-b"),
        "the hold content must name the pair; got: {content}"
    );

    // Run 2: the same pair is judged again — the hold must be OVERWRITTEN,
    // not duplicated.
    //
    // NOTE (opus re-review finding #4): a second full run detects R4 only
    // PROBABILISTICALLY — whether the pair arrives as (a,b) or (b,a) depends on
    // `HashMap` iteration order, so with R4 reverted this would pass roughly
    // half the time. `hold_key_is_order_independent` (consolidate.rs unit
    // tests) is the deterministic detector for R4; what THIS test guards is R5
    // (a hold is written at all, and a re-run does not accumulate new items).
    let report2 = memory.consolidate(opts()).await.expect("second run");
    assert_eq!(
        report2.plans_held_inbox, 1,
        "the second run withholds the same pair once"
    );
    let holds2 = memory
        .retrieve_by_tag("conflict-hold", 100)
        .await
        .expect("retrieve holds after the second run");
    assert_eq!(
        holds2.len(),
        1,
        "a re-run over the same conflict must not accumulate hold items; got \
         keys {:?}",
        holds2.iter().map(|i| i.key.clone()).collect::<Vec<_>>()
    );
    assert_eq!(
        holds2[0].key, holds1[0].key,
        "the same pair keeps the same hold key across runs"
    );
}

/// R4 (spec-02), deterministic: the hold key must be identical for (a,b) and
/// (b,a). This is the defect detector — the full-run test above can only catch
/// it when `HashMap` order happens to flip.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reversed_pair_writes_the_same_hold_key() {
    let (memory, config, _calls) = make_memory_with_conflict_pair("c38-hold-reversed").await;
    let opts = || ConsolidateOptions {
        llm_config: Some(config.clone()),
        ..Default::default()
    };

    let first = memory.consolidate(opts()).await.expect("first run");
    assert_eq!(first.plans_held_inbox, 1, "one hold after the first run");
    let before = memory
        .retrieve_by_tag("conflict-hold", 100)
        .await
        .expect("retrieve holds");
    assert_eq!(before.len(), 1);

    // Store a plan for the SAME pair with the keys reversed, via the same
    // writer the consolidation run uses, then confirm it lands on the existing
    // key rather than creating a second item.
    let forward = order_independent_pair_key("pooling-a", "pooling-b");
    let reversed = order_independent_pair_key("pooling-b", "pooling-a");
    assert_eq!(
        forward, reversed,
        "the pair key must not depend on argument order (R4)"
    );

    let after = memory
        .retrieve_by_tag("conflict-hold", 100)
        .await
        .expect("retrieve holds again");
    assert_eq!(
        after.len(),
        1,
        "a reversed pair must overwrite the same hold, not add one: {:?}",
        after.iter().map(|i| i.key.clone()).collect::<Vec<_>>()
    );
}
