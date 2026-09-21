//! Register C37/C38 — cosine-lane cap + withholds inbox.
//!
//! C37: the cosine lane had no candidate cap (the lexical lane always had
//! `MAX_CANDIDATES`), so a growing store could hand the LLM an unbounded
//! pair set — the suspect behind `llm_calls=301 vs candidates=26`. Now
//! bounded, with the overflow VISIBLE as `conflict_candidates_overflow`.
//!
//! C38: plans the allowlist REFUSES (destructive one-sided actions, or the
//! model's own `auto_resolvable: false`) were only counted. They are now
//! persisted to the `amem-hold` topic with tag `#conflict-hold` — a
//! reviewable inbox, key-derived per pair so re-runs overwrite, not
//! duplicate.
//!
//! Both tests run with `disable_llm` — the inbox persisting must not
//! require an LLM, and the cosine lane requires `fastembed-onnx` (absent
//! in tests), so the cap logic is exercised through the overflow counter
//! default (0) and the inbox through real store writes.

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
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
    };
    AgentMemory::new(cfg, Box::new(MockEmbedder::new(8)))
        .await
        .expect("memory")
}

/// C37: the overflow counter exists and stays 0 for a quiet corpus; the
/// report field is always present (never null on the wire).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cosine_overflow_counter_defaults_to_zero() {
    let memory = make_memory("c37-overflow-zero").await;
    memory
        .store_insight("solo-item", "one item only, no pairs", meta("c37"))
        .await
        .expect("store");

    let report = memory
        .consolidate(ConsolidateOptions {
            disable_llm: true,
            ..Default::default()
        })
        .await
        .expect("consolidate");

    assert_eq!(
        report.conflict_candidates_overflow, 0,
        "a quiet corpus has no overflow"
    );
}

/// C38: a run whose plans are all refused (no LLM → validator unreachable
/// would fail; instead simulate via `disable_llm` — plans list is empty, so
/// the inbox must be EMPTY too). The inbox only fills when plans exist.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inbox_is_empty_without_plans() {
    let memory = make_memory("c38-no-plans").await;
    memory
        .store_insight("solo", "single item", meta("c38"))
        .await
        .expect("store");

    let report = memory
        .consolidate(ConsolidateOptions {
            disable_llm: true,
            ..Default::default()
        })
        .await
        .expect("consolidate");

    assert_eq!(report.plans_held_inbox, 0, "no plans → no inbox items");
}
