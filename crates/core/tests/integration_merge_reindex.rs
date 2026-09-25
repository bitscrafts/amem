//! Register C68 — the LLM `merge` plan that rewrote a canonical item's
//! `content` on disk without re-indexing it.
//!
//! `crate::consolidate::apply_merge` (called from `apply_plans`'s `"merge"`
//! arm) persists the merged content through `RedbStore::store_item` only —
//! that free function has no embedder, so it cannot touch the vector index,
//! the tantivy (BM25) document, or the concept graph. Those three still
//! reflected the PRE-merge content, so the merged item became permanently
//! unreachable through its new wording (same class as register C55, and the
//! write-path mistake spec-07 fixed for synthesis writes — see
//! `integration_synthesis.rs`'s `a_synthesis_is_reachable_through_retrieve_semantic`,
//! whose shape this test copies).
//!
//! The fix: `apply_merge`/`apply_plans` report which canonical key was
//! rewritten (`ConsolidationReport::merged_keys`), and
//! `AgentMemory::consolidate` — which DOES have an embedder — re-indexes
//! each one via `store_insight` after the free `consolidate` function
//! returns.
//!
//! The stub below drives the REAL `LlmEnhancer` (not a hand-written mock of
//! `ConsolidationEnhancer`) against a local HTTP stub, the same pattern as
//! `integration_inbox.rs`'s `spawn_plan_stub`: plain tokio TCP, one canned
//! response per call. The two calls a `"merge"` plan makes are answered
//! differently (validate_conflicts gets a plan, synthesise_merge gets the
//! merged content) by counting accepted connections.

#![cfg(feature = "llm")]

mod test_support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::consolidate::ConsolidateOptions;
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

/// The same positive control used by `integration_inbox.rs` and
/// `integration_validation_failure.rs`: a pair the lexical
/// `ConflictDetector` genuinely flags (shared concepts `{pooling, alpha,
/// pooling_alpha}` with the cue `never` inside the negation window), so the
/// validator is really asked and a real candidate pair reaches
/// `apply_plans`.
async fn store_one_conflict_pair(memory: &AgentMemory) {
    memory
        .store_insight(
            "pooling-a",
            "pooling scheduler alpha bravo",
            meta("c68-topic"),
        )
        .await
        .expect("store a");
    memory
        .store_insight("pooling-b", "never pooling alpha", meta("c68-topic"))
        .await
        .expect("store b");
}

/// The marker term planted ONLY in the LLM-synthesised merged content —
/// absent from both `pooling-a`'s and `pooling-b`'s original text. Finding
/// an item by this term via `retrieve_semantic` after a merge is possible
/// ONLY if the merge actually re-indexed the fulltext/vector state; the pre-
/// fix code leaves the tantivy document (and the embedding) built from the
/// pre-merge content, so the term is unreachable.
const MERGE_MARKER: &str = "zqxmergereindexmarker";

/// A `ConflictResolutionPlan` JSON recommending `merge`, `auto_resolvable:
/// true` — inside `AUTO_APPLICABLE_ACTIONS`, so `apply_plans` executes it
/// rather than withholding it to the review inbox.
const MERGE_PLAN_JSON: &str = r#"{"is_real_conflict": true, "conflict_type": "evidential",
    "confidence": 0.9, "explanation": "both describe the same pooling scheduler behaviour",
    "resolution_options": [{"action": "merge", "reasoning": "combine into one record"}],
    "recommended_action": "merge", "auto_resolvable": true}"#;

/// The `MergedContent` JSON returned to the second call
/// (`synthesise_merge`). `canonical_key: "pooling-a"` keeps the merge
/// deterministic for assertions; `merged_content` carries the marker term
/// that exists nowhere in either source item.
fn merge_content_json() -> String {
    format!(
        r#"{{"merged_content": "pooling scheduler alpha bravo, {MERGE_MARKER} unified record",
        "canonical_key": "pooling-a", "tags": []}}"#
    )
}

/// A local HTTP stub answering Ollama-dialect `/api/generate` calls.
/// `apply_plans`'s `"merge"` arm makes exactly two sequential calls for one
/// candidate pair: `validate_conflicts` first, `synthesise_merge` second
/// (`LlmEnhancer::synthesise_merge` is called only after a plan comes
/// back). The stub counts accepted connections and serves
/// `MERGE_PLAN_JSON` for the first, `merge_content_json()` for every call
/// after that.
async fn spawn_merge_stub() -> (LlmConfig, Arc<AtomicUsize>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind stub listener");
    let addr = listener.local_addr().expect("stub addr");
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_task = Arc::clone(&calls);
    let plan_body = serde_json::json!({ "response": MERGE_PLAN_JSON }).to_string();
    let merge_body = serde_json::json!({ "response": merge_content_json() }).to_string();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let calls = Arc::clone(&calls_task);
            let plan_body = plan_body.clone();
            let merge_body = merge_body.clone();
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
                let call_index = calls.fetch_add(1, Ordering::SeqCst);
                let body = if call_index == 0 {
                    &plan_body
                } else {
                    &merge_body
                };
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

/// R1 (the brief's acceptance test): after a merge, `retrieve_semantic`
/// finds the canonical item by a term that exists ONLY in the merged text.
/// Fails on the pre-fix tree because `apply_merge` never re-indexes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_merged_item_is_reachable_by_a_term_only_in_the_merged_content() {
    let memory = make_memory("c68-merge-reachable").await;
    store_one_conflict_pair(&memory).await;
    let (config, calls) = spawn_merge_stub().await;

    let report = memory
        .consolidate(ConsolidateOptions {
            llm_config: Some(config),
            ..Default::default()
        })
        .await
        .expect("consolidate");

    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "expected exactly one validate_conflicts call and one synthesise_merge call"
    );
    assert_eq!(report.plans_merged, 1, "report: {report:?}");
    assert_eq!(
        report.merged_keys,
        vec!["pooling-a".to_string()],
        "report: {report:?}"
    );
    assert_eq!(
        report.merges_reindexed, 1,
        "the merged key must be re-indexed exactly once: {report:?}"
    );
    assert_eq!(
        report.merges_reindex_failed, 0,
        "re-index must not fail: {report:?}"
    );

    let found = memory
        .retrieve_semantic(None, MERGE_MARKER, 5)
        .await
        .expect("retrieve_semantic");
    assert!(
        found.iter().any(|(item, _)| item.key == "pooling-a"),
        "merged canonical item not reachable by a term only in its merged \
         content: {:?}",
        found.iter().map(|(i, _)| &i.key).collect::<Vec<_>>()
    );

    // R2 control: the absorbed key is archived, not just left dangling.
    let absorbed = memory.get_item("pooling-b").await.expect("get_item");
    assert!(
        absorbed.is_none(),
        "pooling-b must be archived (invisible to normal retrieval) after the merge"
    );
}

/// R2 control: with the LLM disabled, no merge happens and the new counters
/// all stay at zero — the reindex step must be a no-op when there is
/// nothing to reindex, not a failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_merge_means_no_reindex_work() {
    let memory = make_memory("c68-no-merge").await;
    store_one_conflict_pair(&memory).await;

    let report = memory
        .consolidate(ConsolidateOptions {
            disable_llm: true,
            ..Default::default()
        })
        .await
        .expect("consolidate");

    assert_eq!(report.plans_merged, 0);
    assert!(report.merged_keys.is_empty(), "report: {report:?}");
    assert_eq!(report.merges_reindexed, 0);
    assert_eq!(report.merges_reindex_failed, 0);
}
