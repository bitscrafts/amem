//! Register C71 — C68 fixed ONE instance of a whole CLASS of bug: any
//! consolidation write that goes through `RedbStore::store_item` directly
//! (no embedder reachable at that call site) leaves the fulltext `key_terms`
//! field stale. `key_terms` indexes TAGS as well as key segments
//! (`FulltextIndex::identity_terms_text`, register C53c), so an item that
//! gains a tag through such a write becomes permanently unreachable by that
//! tag through the fulltext/search path — `retrieve_by_tag` still finds it
//! (separate `TAG_INDEX` table), which is why this class of bug hid for so
//! long.
//!
//! Three more sites had the same shape as the already-fixed LLM merge path:
//!   - `tag_conflict_pair` (conflict tagging — adds `#conflict`)
//!   - `persist_inferred_types` (type-inference backfill — adds `type:<t>`)
//!   - the Layer 1 (lexical) and Layer 2 (cosine) duplicate-merge blocks
//!     (the winner's tag set becomes the UNION of both items' tags)
//!
//! The fix reuses the C68 machinery: `ConsolidationReport::merged_keys` for
//! the two duplicate-merge sites (they really are merges), and a new
//! `ConsolidationReport::stale_tag_keys` for the two tag-only sites (they are
//! NOT merges — folding them into `merged_keys` would make
//! `merges_reindexed` lie about how many merges actually happened).
//! `AgentMemory::consolidate` re-indexes both lists via `store_insight`.
//!
//! All three tests below keep the corpus below `calibration_sample_size` so
//! the HNSW vector lane never activates (`HnswBackend::search` returns
//! `Ok(vec![])` pre-calibration) — this isolates the assertion to the
//! fulltext/BM25 lane, the one this register actually repairs, exactly like
//! `integration_merge_reindex.rs`'s C68 tests.

mod test_support;

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::consolidate::ConsolidateOptions;
use agent_memory_core::embedder::MockEmbedder;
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
        // Kept above every test's item count so the HNSW graph never builds
        // (see module docs) — the vector lane must stay inert.
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    AgentMemory::new(cfg, Box::new(MockEmbedder::new(8)))
        .await
        .expect("memory")
}

/// R1 (the brief's acceptance test), type-inference site (`persist_inferred_types`,
/// consolidate.rs). Fails on the pre-fix tree: `found` is empty because the
/// backfilled `type:benchmark` tag was written via `store.store_item` (no
/// embedder), so the fulltext `key_terms` field for `widget-1` still reads
/// just `widget-1 benchmark` — the token `type` never entered the index.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_type_backfilled_item_is_reachable_by_the_new_type_term() {
    let memory = make_memory("c71-type-reachable").await;

    let content = "some generic prose about a device under test";
    assert!(
        !content.contains("type"),
        "PRECONDITION: the word 'type' must be absent from content, key, and \
         the item's original tags, or this test proves nothing"
    );
    memory
        .store_insight("widget-1", content, {
            let mut m = meta("t71");
            // Rule 1 (`infer_type`): a raw tag naming a type word directly.
            m.tags = vec!["benchmark".to_string()];
            m
        })
        .await
        .expect("store widget-1");

    let report = memory
        .consolidate(ConsolidateOptions {
            infer_types: true,
            disable_llm: true,
            ..Default::default()
        })
        .await
        .expect("consolidate");

    assert_eq!(report.memories_typed, 1, "report: {report:?}");
    assert_eq!(
        report.stale_tag_keys,
        vec!["widget-1".to_string()],
        "report: {report:?}"
    );
    assert_eq!(
        report.stale_tag_reindexed, 1,
        "the retagged key must be re-indexed exactly once: {report:?}"
    );
    assert_eq!(
        report.stale_tag_reindex_failed, 0,
        "re-index must not fail: {report:?}"
    );
    // R2 control: this is a repair, not new consolidation behaviour.
    assert!(report.merged_keys.is_empty(), "report: {report:?}");

    // The new tag is visible on the live record...
    let item = memory
        .get_item("widget-1")
        .await
        .expect("get_item")
        .expect("widget-1 must still exist");
    assert!(
        item.metadata.tags.contains(&"type:benchmark".to_string()),
        "tags: {:?}",
        item.metadata.tags
    );

    // ...and (THE point of this test) reachable through the fulltext/search
    // path by a term that exists ONLY in the newly-added tag text.
    let found = memory
        .retrieve_semantic(None, "type", 5)
        .await
        .expect("retrieve_semantic");
    assert!(
        found.iter().any(|(item, _)| item.key == "widget-1"),
        "type-backfilled item not reachable by a term only in its new tag: {:?}",
        found.iter().map(|(i, _)| &i.key).collect::<Vec<_>>()
    );

    // retrieve_by_tag (separate TAG_INDEX table) has always worked — this
    // asymmetry is exactly what made the fulltext gap easy to miss.
    let by_tag = memory
        .retrieve_by_tag("type:benchmark", 100)
        .await
        .expect("retrieve_by_tag");
    assert!(by_tag.iter().any(|i| i.key == "widget-1"));
}

/// Layer 1 (lexical) duplicate merge: the winner's tag set becomes the union
/// of both items' tags, but `store_item` (no embedder at that call site)
/// leaves the winner's fulltext doc built from its PRE-merge tags. Fails on
/// the pre-fix tree because the loser's tag never reaches the winner's
/// fulltext document.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lexically_merged_item_is_reachable_by_the_losers_unioned_tag() {
    let memory = make_memory("c71-merge-tag-union").await;

    // Identical content -> Jaccard concept similarity == 1.0, comfortably
    // above the default 0.95 merge threshold, without needing embeddings.
    let content = "pooling scheduler gamma delta concept marker text";
    memory
        .store_insight("dup-a", content, {
            let mut m = meta("dup-topic");
            m.importance = 0.9; // higher importance -> merge winner
            m
        })
        .await
        .expect("store dup-a");
    memory
        .store_insight("dup-b", content, {
            let mut m = meta("dup-topic");
            m.importance = 0.1;
            m.tags = vec!["onlyonb".to_string()];
            m
        })
        .await
        .expect("store dup-b");

    let report = memory
        .consolidate(ConsolidateOptions {
            disable_llm: true,
            // `extract_concepts` folds TAGS into the concept set too (it
            // also derives a bigram from the last content word + the tag),
            // so dup-b's extra `onlyonb` tag alone contributes 2 concepts
            // dup-a lacks: 13 shared content concepts / 15 union ~= 0.867,
            // at otherwise-identical content. Lower the threshold rather
            // than the shared-concept count, same convention
            // `integration_consolidate.rs`'s duplicate-merge test uses
            // ("Lower threshold to trigger merge on Jaccard similarity").
            merge_similarity_threshold: 0.8,
            ..Default::default()
        })
        .await
        .expect("consolidate");

    assert_eq!(report.duplicates_merged, 1, "report: {report:?}");
    assert_eq!(
        report.merged_keys,
        vec!["dup-a".to_string()],
        "report: {report:?}"
    );
    assert_eq!(
        report.merges_reindexed, 1,
        "the merged winner must be re-indexed exactly once: {report:?}"
    );
    assert_eq!(report.merges_reindex_failed, 0, "report: {report:?}");
    // R2 control: a Layer 1 merge is not a tag-only rewrite.
    assert!(report.stale_tag_keys.is_empty(), "report: {report:?}");

    let winner = memory
        .get_item("dup-a")
        .await
        .expect("get_item")
        .expect("dup-a must survive as the merge winner");
    assert!(
        winner.metadata.tags.contains(&"onlyonb".to_string()),
        "the winner must carry the union of both tag sets: {:?}",
        winner.metadata.tags
    );
    assert!(
        memory.get_item("dup-b").await.expect("get_item").is_none(),
        "the loser must be archived (invisible to normal retrieval)"
    );

    let found = memory
        .retrieve_semantic(None, "onlyonb", 5)
        .await
        .expect("retrieve_semantic");
    assert!(
        found.iter().any(|(item, _)| item.key == "dup-a"),
        "merged winner not reachable by a tag term that existed ONLY on the \
         absorbed loser: {:?}",
        found.iter().map(|(i, _)| &i.key).collect::<Vec<_>>()
    );
}

/// Conflict tagging (`tag_conflict_pair`, called from `apply_plans`'s
/// `"tag_conflict"` arm): both items gain `#conflict`, written via
/// `store_item` with no embedder. Drives the REAL `LlmEnhancer` against a
/// local HTTP stub answering a `tag_conflict` plan — same harness shape as
/// `integration_merge_reindex.rs`'s C68 test, minus the second
/// (`synthesise_merge`) call that only the `"merge"` action needs.
#[cfg(feature = "llm")]
mod conflict_tag_reindex {
    use super::*;
    use agent_memory_core::llm::LlmConfig;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    async fn store_one_conflict_pair(memory: &AgentMemory) {
        memory
            .store_insight(
                "pooling-a",
                "pooling scheduler alpha bravo",
                meta("c71-tag-topic"),
            )
            .await
            .expect("store a");
        memory
            .store_insight("pooling-b", "never pooling alpha", meta("c71-tag-topic"))
            .await
            .expect("store b");
    }

    const TAG_PLAN_JSON: &str = r#"{"is_real_conflict": true, "conflict_type": "evidential",
        "confidence": 0.9, "explanation": "both describe the same pooling scheduler behaviour",
        "resolution_options": [{"action": "tag_conflict", "reasoning": "flag for human review"}],
        "recommended_action": "tag_conflict", "auto_resolvable": true}"#;

    /// A local HTTP stub answering exactly one Ollama-dialect `/api/generate`
    /// call with a `tag_conflict` plan (`validate_conflicts`'s only call for
    /// this action — unlike `"merge"`, `tag_conflict` never calls
    /// `synthesise_merge`).
    async fn spawn_tag_stub() -> (LlmConfig, Arc<AtomicUsize>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stub listener");
        let addr = listener.local_addr().expect("stub addr");
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_task = Arc::clone(&calls);
        let body = serde_json::json!({ "response": TAG_PLAN_JSON }).to_string();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let calls = Arc::clone(&calls_task);
                let body = body.clone();
                tokio::spawn(async move {
                    let mut buf: Vec<u8> = Vec::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        let head_end =
                            buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4);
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_conflict_tagged_item_is_reachable_by_the_conflict_tag() {
        let memory = make_memory("c71-conflict-tag-reachable").await;
        store_one_conflict_pair(&memory).await;
        let (config, calls) = spawn_tag_stub().await;

        let report = memory
            .consolidate(ConsolidateOptions {
                llm_config: Some(config),
                ..Default::default()
            })
            .await
            .expect("consolidate");

        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "tag_conflict must make exactly one validate_conflicts call and \
             no synthesise_merge call"
        );
        assert_eq!(report.plans_tagged, 2, "report: {report:?}");
        let mut keys = report.stale_tag_keys.clone();
        keys.sort();
        assert_eq!(
            keys,
            vec!["pooling-a".to_string(), "pooling-b".to_string()],
            "report: {report:?}"
        );
        assert_eq!(
            report.stale_tag_reindexed, 2,
            "both conflict-tagged keys must be re-indexed: {report:?}"
        );
        assert_eq!(report.stale_tag_reindex_failed, 0, "report: {report:?}");
        // R2 control: tagging is not merging.
        assert!(report.merged_keys.is_empty(), "report: {report:?}");

        let found = memory
            .retrieve_semantic(None, "conflict", 5)
            .await
            .expect("retrieve_semantic");
        let found_keys: Vec<&String> = found.iter().map(|(i, _)| &i.key).collect();
        assert!(
            found.iter().any(|(item, _)| item.key == "pooling-a"),
            "pooling-a not reachable by the new #conflict tag: {found_keys:?}"
        );
        assert!(
            found.iter().any(|(item, _)| item.key == "pooling-b"),
            "pooling-b not reachable by the new #conflict tag: {found_keys:?}"
        );
    }
}

