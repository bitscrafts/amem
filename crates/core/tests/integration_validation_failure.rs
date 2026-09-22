//! Register C22 — failure must be distinguishable from success.
//!
//! `docs/04-development/research-memory-synthesis-self-improvement-and-automation.md`
//! §0.2 and recommendation #1; `OPEN-REGISTER.md` C22/C31.
//!
//! The defect: three measured production nights showed
//! `conflicts_detected ≈ 3000`, `validated = 0`, `false_positive = 0` with
//! `llm_calls = detected + 27` — *every* LLM call made, *zero* verdicts
//! returned — yet HTTP 200 and cron exit 0. The report read "3302 conflicts,
//! 0 false positives", i.e. "all real". A wholly broken validation night was
//! byte-identical to a clean one.
//!
//! The fix under test: when the validator is asked to judge at least one
//! candidate pair and returns no verdict for any of them, `consolidate`
//! returns `Error::ValidationFailed` instead of a report. An *empty* candidate
//! set stays a legitimate zero (a quiet corpus is not a failure) and stays
//! visible as `validation_pairs_sent = 0`.
//!
//! All tests are gated on the `llm` feature (the validator is).

#![cfg(feature = "llm")]

mod test_support;

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::consolidate::ConsolidateOptions;
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::llm::LlmConfig;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::types::{MemoryScope, Metadata};
use chrono::Utc;

/// An `LlmConfig` aimed at a **closed port**, so every call fails at the
/// transport layer. `max_retries: 0` keeps the test fast — with retries the
/// client would back off three times per pair before giving up, which is the
/// same failure class but needlessly slow to demonstrate.
fn unreachable_llm_config() -> LlmConfig {
    LlmConfig {
        base_url: "http://127.0.0.1:1".to_string(),
        model: "test-model".to_string(),
        api_key: None,
        api: agent_memory_core::llm::LlmApi::Ollama,
        timeout_secs: 1,
        max_retries: 0,
        max_concurrent: 2,
        num_predict: 256,
        think: Some(false),
    }
}

fn item_meta(topic: &str) -> Metadata {
    Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: vec![],
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp: Utc::now(),
        importance: 0.9,
    }
}

/// A pair the lexical detector genuinely flags (mirrors the detector's own
/// positive control in `conflict.rs`: shared concepts `{pooling, alpha,
/// pooling_alpha}` with the cue `never` inside the negation window). Without
/// a real candidate the validator is never asked anything, which would test
/// the wrong branch.
async fn store_one_conflict_pair(memory: &AgentMemory) {
    memory
        .store_insight(
            "pooling-a",
            "pooling scheduler alpha bravo",
            item_meta("c22-topic"),
        )
        .await
        .expect("store a");
    memory
        .store_insight("pooling-b", "never pooling alpha", item_meta("c22-topic"))
        .await
        .expect("store b");
}

/// THE regression test. Candidates exist, every LLM call fails, so the run
/// must be an ERROR — not a report saying `validated = 0`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn zero_verdicts_from_a_nonempty_candidate_set_is_an_error() {
    let data_dir = test_support::tmp_workspace("c22-zero-verdicts");
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let memory = AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .expect("memory");

    store_one_conflict_pair(&memory).await;

    let opts = ConsolidateOptions {
        llm_config: Some(unreachable_llm_config()),
        ..Default::default()
    };
    let result = memory.consolidate(opts).await;

    match result {
        Err(agent_memory_core::error::Error::ValidationFailed { pairs_sent, detail }) => {
            // The candidate set had to be non-empty for this branch to be
            // the right one — otherwise the test would pass while proving
            // nothing (the "check that tests the wrong surface" class this
            // project has been burned by before).
            assert!(
                pairs_sent > 0,
                "ValidationFailed must report the pairs it was asked to judge"
            );
            assert!(
                detail.contains("call_failures="),
                "detail must name the failure classes, got: {detail}"
            );
        }
        Err(other) => panic!("expected ValidationFailed, got a different error: {other}"),
        Ok(report) => panic!(
            "a validator that returned zero verdicts for {} candidate(s) must be an \
             error, but the run reported success: conflicts_validated={}, \
             validation_pairs_sent={}",
            report.conflict_candidates_evaluated,
            report.conflicts_validated,
            report.validation_pairs_sent
        ),
    }
}

/// The negative control that keeps the fix honest: with **no** candidates,
/// an unreachable LLM must NOT produce an error. A corpus with nothing to
/// validate is a legitimate quiet night, and `validation_pairs_sent = 0`
/// reports it as such. Without this test, "error on zero verdicts" could
/// regress into "error whenever the LLM is down", which would deadlock
/// first-time or small corpora.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_candidate_set_is_not_an_error() {
    let data_dir = test_support::tmp_workspace("c22-empty-candidates");
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let memory = AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .expect("memory");

    // Two unrelated items: no shared concepts, so no candidate pair.
    memory
        .store_insight(
            "unrelated-a",
            "quantization codebook calibration procedure",
            item_meta("c22-quiet"),
        )
        .await
        .expect("store a");
    memory
        .store_insight(
            "unrelated-b",
            "whiskey tango foxtrot golf hotel",
            item_meta("c22-quiet"),
        )
        .await
        .expect("store b");

    let opts = ConsolidateOptions {
        llm_config: Some(unreachable_llm_config()),
        ..Default::default()
    };
    let report = memory
        .consolidate(opts)
        .await
        .expect("an empty candidate set must not be a validation failure");

    assert_eq!(
        report.validation_pairs_sent, 0,
        "nothing was submitted, so the run must say so plainly"
    );
    assert_eq!(report.conflicts_validated, 0);
}

/// The counters must be readable on the success path too — the whole point is
/// that a consumer can tell "all judged" from "none judged" without inferring.
/// With the LLM disabled there is no validator, so the counters stay at zero
/// and the run succeeds (no enhancer ⇒ nobody was asked ⇒ nothing failed).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn counters_are_visible_and_disable_llm_still_succeeds() {
    let data_dir = test_support::tmp_workspace("c22-disable-llm");
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let memory = AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
        .await
        .expect("memory");

    store_one_conflict_pair(&memory).await;

    let opts = ConsolidateOptions {
        llm_config: Some(unreachable_llm_config()),
        disable_llm: true,
        ..Default::default()
    };
    let report = memory
        .consolidate(opts)
        .await
        .expect("disable_llm must never fail on validation");

    assert_eq!(
        report.validation_pairs_sent, 0,
        "with the enhancer disabled no pair is submitted"
    );
    assert_eq!(report.validation_call_failures, 0);
    assert_eq!(report.validation_unparseable, 0);
}
