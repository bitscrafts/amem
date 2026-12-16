//! Tests for the C48 gate: does the concept graph earn a retrieval lane?
//!
//! The measurement is only meaningful if the machinery around it is honest, so
//! these tests pin the machinery:
//!
//!   * the leave-one-out subtraction really is a round trip (otherwise every
//!     measurement is taken against a corrupted graph);
//!   * the recovery metric distinguishes the two conditions rather than counting
//!     items raw BM25 already found;
//!   * an empty population reports UNDEFINED, not 0% (which would read as a
//!     failed lane when nothing was actually testable).

use agent_memory_core::graph::ConceptGraph;
use agent_memory_core::graph_lane::{
    Arm, DEFAULT_EXPANSION_LIMIT, DEFAULT_LANE_K, DEFAULT_SEED_TERMS, SeedMode, index_corpus,
    leave_one_out_recovery, leave_one_out_recovery_seeded, masked_seed_recovery, summarize,
};
use agent_memory_core::types::{MemoryItem, MemoryScope, Metadata};

// ===================================================================
// spec-10: opus's ordered fixes 1-5, as testable properties.
// ===================================================================

use agent_memory_core::graph_lane_paired::{
    HarmReport, PairedReport, SweepMode, df_bucket, fused_harm_arm, is_bigram,
    masked_seed_recovery_paired, sibling_seed,
};

// ===================================================================
// spec-11: the stage-7 THEMATIC (family) recall gate.
//
// Relevance here comes from `key_family` -- a property of the item KEYS, not of
// any graph edge -- which is what makes this protocol NOT self-labeled (the flaw
// that made the masked protocol's 9.10% fake).
// ===================================================================

use agent_memory_core::graph_lane_paired::family_recall;

/// Independent recomputation of content-concept document frequency, mirroring
/// `graph_lane::content_document_frequencies` (private to that module) so
/// these external tests can check the null arm's df-bucket contract without
/// needing to widen that function's visibility.
fn content_df_map(items: &[MemoryItem]) -> std::collections::HashMap<String, u32> {
    let mut df = std::collections::HashMap::new();
    for it in items {
        for c in agent_memory_core::graph::extract_concepts(&it.content, &it.metadata.tags) {
            *df.entry(c).or_insert(0) += 1;
        }
    }
    df
}

fn item(key: &str, content: &str, tags: &[&str]) -> MemoryItem {
    MemoryItem {
        key: key.to_string(),
        content: content.to_string(),
        metadata: Metadata {
            topic: "t".to_string(),
            related_topics: vec![],
            tags: tags.iter().map(|s| s.to_string()).collect(),
            scope: MemoryScope::Topic("t".to_string()),
            importance: 0.5,
            timestamp: chrono::Utc::now(),
        },
    }
}

/// A small corpus with a deliberate concept overlap: `alpha`/`beta` co-occur in
/// two items, so the graph has something real to expand along.
fn corpus() -> Vec<MemoryItem> {
    vec![
        item("t/alpha-one", "alpha beta gamma pipeline", &["type:ops"]),
        item("t/alpha-two", "alpha beta delta scheduler", &["type:ops"]),
        item("t/unrelated", "gardening compost tomatoes", &["type:note"]),
        item("t/beta-three", "beta epsilon zeta worker", &["type:fix"]),
    ]
}

/// A corpus big enough for the PAIRED protocol to have same-bucket, same-kind
/// peers to draw null replacements from. The 4-item `corpus()` above is too small:
/// every raw expansion term is unique, so no bucket has a second member and the
/// paired protocol correctly skips everything (measured: `total == 0`).
///
/// Built so that:
///   * several items share a `t/` key family (for the sibling protocol),
///   * each rare term has a peer in the same df bucket and of the same kind,
///   * there is a repeated term, so a df bucket has more than one member.
fn paired_corpus() -> Vec<MemoryItem> {
    let mut v = Vec::new();
    // Six siblings, each with a distinct rare bigram but sharing common words, so
    // df buckets are populated and the null has peers to choose from.
    for i in 0..6 {
        v.push(item(
            &format!("t/fam-{i}"),
            &format!("alpha beta gamma{0} pipeline worker{0} scheduler", i % 3),
            &["type:ops"],
        ));
    }
    // A second family, so `sibling_seed` has non-trivial structure.
    for i in 0..4 {
        v.push(item(
            &format!("u/fam-{i}"),
            &format!("delta epsilon zeta{0} worker{0} pipeline", i % 2),
            &["type:fix"],
        ));
    }
    // An activity family, which the sibling protocol must EXCLUDE.
    for i in 0..3 {
        v.push(item(
            &format!("workspace/activity/2026092{i}/row{i}"),
            &format!("task ended completed model{0} platform", i % 2),
            &["type:activity"],
        ));
    }
    v
}

fn tmp(name: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!("amem-loo-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

/// The family protocol needs the same shape the sibling protocol already uses, so
/// this is `paired_corpus()`: `key_family` groups `t/fam-N` into ONE family "t"
/// (6 members) and `u/fam-N` into "u" (4 members), and the activity rows are a
/// 3-member family of keys that the activity rule must exclude.
///
/// The FIRST attempt at this fixture gave each item its own distinct rare token
/// (`alpha0`, `alpha1`, ...), so every concept had df=1 and NO sibling seed could
/// ever qualify (a seed needs `2 <= df`) -- the protocol correctly measured nothing
/// and the tests caught it as `total == 0` rather than a fake green.
fn family_corpus() -> Vec<MemoryItem> {
    paired_corpus()
}
mod part1;
mod part2;
mod part3;
mod part4;
