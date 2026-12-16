//! Integration tests for spec-07 memory synthesis (register C39 stage 6):
//! `AgentMemory::run_synthesis`, its interaction with `store_insight` (G6),
//! the merge guard (R12), and the `synthesise: false` no-op contract (N3).
//!
//! No `llm` feature: every [`ClusterSynthesiser`] here is an in-test mock
//! that records calls and returns scripted [`SynthesisAttempt`]s.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::consolidate::ConsolidateOptions;
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::error::Error;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::synthesis::{Cluster, ClusterSynthesiser, SynthesisAttempt, SynthesisDraft};
use agent_memory_core::types::{MemoryScope, Metadata};
use async_trait::async_trait;
use chrono::{Duration, Utc};
#[path = "../test_support.rs"]
mod test_support;

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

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

fn meta(topic: &str, tags: &[&str], importance: f32, timestamp: chrono::DateTime<Utc>) -> Metadata {
    Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: tags.iter().map(|t| t.to_string()).collect(),
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp,
        importance,
    }
}

/// A word-like token (letters only) so `graph::extract_concepts`'s shape
/// filter never drops it and it clears the length >= 4 gate.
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

/// Content long enough to clear `MIN_SYNTHESIS_CHARS` (80) but well under
/// `MAX_SYNTHESIS_CHARS` (2000), naming `label` so callers can search for it.
fn long_content(label: &str) -> String {
    format!(
        "This synthesis reports the shared generalisation across the cited items for {label}, \
         observed consistently among every member record considered in this cluster."
    )
}

// ---------------------------------------------------------------------------
// R8 — reachability
// ---------------------------------------------------------------------------

/// Always drafts a valid synthesis citing every member of whichever cluster
/// it is asked about, with content naming the cluster's concept.
struct AlwaysValidDraft {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl ClusterSynthesiser for AlwaysValidDraft {
    async fn synthesise_cluster(&self, cluster: &Cluster) -> SynthesisAttempt {
        self.calls.fetch_add(1, Ordering::SeqCst);
        SynthesisAttempt::Draft(SynthesisDraft {
            content: long_content(&cluster.concept),
            cites: cluster.members.iter().map(|m| m.key.clone()).collect(),
        })
    }
}

/// Drafts a valid synthesis whose content contains a fixed marker token, for
/// tests that need to search for the synthesis by that token.
struct MarkerDraft {
    marker: &'static str,
}

#[async_trait]
impl ClusterSynthesiser for MarkerDraft {
    async fn synthesise_cluster(&self, cluster: &Cluster) -> SynthesisAttempt {
        SynthesisAttempt::Draft(SynthesisDraft {
            content: format!(
                "This synthesis names the shared pattern {} across the cited items: {}.",
                self.marker,
                long_content(&cluster.concept)
            ),
            cites: cluster.members.iter().map(|m| m.key.clone()).collect(),
        })
    }
}

async fn store_quantizer_drift_cluster(memory: &AgentMemory) -> Vec<String> {
    let now = Utc::now();
    let mut keys = Vec::new();
    for i in 0..3 {
        let key = format!("fact/qd/{i}");
        let content = format!("quantizerdrift {} observation detail", word(i));
        memory
            .store_insight(&key, &content, meta("r8", &[], 0.5, now))
            .await
            .expect("store fact");
        keys.push(key);
    }
    keys
}

// ---------------------------------------------------------------------------
// R9 — every attempt lands in exactly one counter
// ---------------------------------------------------------------------------

struct KeyedScript {
    by_topic: HashMap<String, SynthesisAttempt>,
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl ClusterSynthesiser for KeyedScript {
    async fn synthesise_cluster(&self, cluster: &Cluster) -> SynthesisAttempt {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.by_topic
            .get(&cluster.topic)
            .cloned()
            .unwrap_or(SynthesisAttempt::Declined)
    }
}

async fn store_cluster(memory: &AgentMemory, topic: &str, concept: &str) -> Vec<String> {
    let now = Utc::now();
    let mut keys = Vec::new();
    for i in 0..3 {
        let key = format!("{topic}/m{i}");
        let content = format!("{concept} {} filler detail", word(i));
        memory
            .store_insight(&key, &content, meta(topic, &[], 0.5, now))
            .await
            .expect("store fact");
        keys.push(key);
    }
    keys
}

// ---------------------------------------------------------------------------
// R11 — nothing-to-do vs produced-nothing
// ---------------------------------------------------------------------------

struct AlwaysCallFailed {
    calls: Arc<AtomicUsize>,
}
#[async_trait]
impl ClusterSynthesiser for AlwaysCallFailed {
    async fn synthesise_cluster(&self, _cluster: &Cluster) -> SynthesisAttempt {
        self.calls.fetch_add(1, Ordering::SeqCst);
        SynthesisAttempt::CallFailed("boom".to_string())
    }
}

struct AlwaysDeclined {
    calls: Arc<AtomicUsize>,
}
#[async_trait]
impl ClusterSynthesiser for AlwaysDeclined {
    async fn synthesise_cluster(&self, _cluster: &Cluster) -> SynthesisAttempt {
        self.calls.fetch_add(1, Ordering::SeqCst);
        SynthesisAttempt::Declined
    }
}

// ---------------------------------------------------------------------------
// R12 — the merge guard
// ---------------------------------------------------------------------------

fn shared_big_content(seed: usize, n: usize) -> String {
    (0..n)
        .map(word)
        .map(|w| format!("{w}{seed}z"))
        .collect::<Vec<_>>()
        .join(" ")
}
mod part1;
mod part2;
