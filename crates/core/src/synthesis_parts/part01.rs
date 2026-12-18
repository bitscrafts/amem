use std::collections::{HashMap, HashSet};

use chrono::Utc;

use crate::consolidate::HOLD_TOPIC;
use crate::graph::extract_concepts;
use crate::types::{MemoryItem, MemoryScope, Metadata, type_tag};

// ---------------------------------------------------------------------------
// R1 — constants
// ---------------------------------------------------------------------------

/// Minimum live members a concept needs to become a cluster candidate.
pub const MIN_CLUSTER_SIZE: usize = 3;
/// A concept present in more members than this is too common to be a
/// meaningful cluster — counted in [`ClusterSelection::too_common`], never
/// clustered.
pub const MAX_CLUSTER_SIZE: usize = 16;
/// Minimum distinct citations a draft must carry to be accepted.
pub const MIN_CITATIONS: usize = 3;
/// Maximum synthesis depth: a depth-2 synthesis cites depth-1 syntheses;
/// nothing is ever synthesised from a depth-2 item.
pub const MAX_SYNTHESIS_DEPTH: u8 = 2;
/// Per-run cap on [`ClusterSynthesiser`] calls, summed across every depth
/// level in one [`crate::memory::AgentMemory::run_synthesis`] run.
pub const MAX_SYNTHESIS_CALLS_PER_RUN: usize = 10;
/// Wall-clock budget, in seconds, for *starting* calls in one run. A call
/// already in flight when the deadline passes is allowed to finish.
pub const SYNTHESIS_DEADLINE_SECS: u64 = 600;
/// Cluster-member content is truncated to this many chars (char boundary)
/// before being placed in an LLM prompt.
pub const MAX_MEMBER_CHARS: usize = 600;
/// Minimum trimmed content length for an accepted synthesis.
pub const MIN_SYNTHESIS_CHARS: usize = 80;
/// Maximum trimmed content length for an accepted synthesis.
pub const MAX_SYNTHESIS_CHARS: usize = 2000;
/// Jaccard similarity (over member-key sets) at or above which a candidate
/// cluster is treated as a near-duplicate of an already-selected cluster.
pub const CLUSTER_OVERLAP_JACCARD: f64 = 0.8;
/// Fixed importance assigned to every written synthesis.
pub const SYNTHESIS_IMPORTANCE: f32 = 0.6;

/// Tag prefix: `cites:<member-key>`, one per citation.
pub const CITES_TAG_PREFIX: &str = "cites:";
/// Tag prefix: `synthesis-depth:<n>`.
pub const DEPTH_TAG_PREFIX: &str = "synthesis-depth:";
/// Tag prefix: `synthesis-concept:<concept>`.
pub const CONCEPT_TAG_PREFIX: &str = "synthesis-concept:";

/// The `conflict-hold` tag (matches `consolidate.rs`'s withholds-inbox
/// literal) — hold items are never cluster members even when, by mistake,
/// they are not also under [`HOLD_TOPIC`].
const CONFLICT_HOLD_TAG: &str = "conflict-hold";

// ---------------------------------------------------------------------------
// R2 — depth
// ---------------------------------------------------------------------------

/// The synthesis depth of `item`: `Some(0)` for a non-synthesis item (a
/// fact), `Some(n)` (`1 <= n <= MAX_SYNTHESIS_DEPTH`) for a well-formed
/// synthesis, `None` for anything malformed — missing, duplicated, or
/// out-of-range `synthesis-depth:` tag. `None` items are never cluster
/// members and never valid citations: depth is fail-closed, not
/// best-effort.
pub fn synthesis_depth(item: &MemoryItem) -> Option<u8> {
    let synthesis_tag = type_tag("synthesis");
    if !item.metadata.tags.iter().any(|t| t == &synthesis_tag) {
        return Some(0);
    }
    let depth_tags: Vec<&str> = item
        .metadata
        .tags
        .iter()
        .filter_map(|t| t.strip_prefix(DEPTH_TAG_PREFIX))
        .collect();
    if depth_tags.len() != 1 {
        return None;
    }
    let n: u8 = depth_tags[0].parse().ok()?;
    if (1..=MAX_SYNTHESIS_DEPTH).contains(&n) {
        Some(n)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// R4 — cluster selection
// ---------------------------------------------------------------------------

/// One candidate (later: selected) cluster: every live item, at depth
/// `depth - 1`, sharing `concept` within `topic`.
#[derive(Debug, Clone)]
pub struct Cluster {
    pub topic: String,
    pub concept: String,
    pub depth: u8,
    /// Sorted by key (R4).
    pub members: Vec<MemoryItem>,
}

/// Result of [`select_clusters`]: the selected clusters plus every reason a
/// candidate did NOT become one, so a dry run can account for every concept
/// it looked at.
#[derive(Debug, Clone, Default)]
pub struct ClusterSelection {
    pub clusters: Vec<Cluster>,
    /// Concepts with more than [`MAX_CLUSTER_SIZE`] eligible members.
    pub too_common: usize,
    /// Candidates skipped because their member set overlapped an
    /// already-selected cluster at or above [`CLUSTER_OVERLAP_JACCARD`].
    pub overlapping: usize,
    /// Items carrying a `type:synthesis` tag whose depth could not be
    /// determined ([`synthesis_depth`] returned `None`).
    pub malformed_depth: usize,
}

/// Deterministically select clusters at `depth` (`1..=MAX_SYNTHESIS_DEPTH`)
/// from `corpus`. Pure: no store, no I/O, no randomness — the same corpus
/// (in any input order) always produces the same `clusters` list.
///
/// Eligible member (all must hold): `topic != HOLD_TOPIC`; no
/// `conflict-hold` tag; `synthesis_depth(item) == Some(depth - 1)`; for
/// `depth == 1`, additionally no `type:activity` / `type:note` tag (ledger
/// rows are never synthesised from).
///
/// Members are grouped by `(topic, concept)` using
/// [`extract_concepts`]`(&item.content, &[])` — **content only**, so shared
/// tags (`type:`, `cites:`, `pinned`) can never form a cluster on their own.
pub fn select_clusters(corpus: &[MemoryItem], depth: u8) -> ClusterSelection {
    let mut malformed_depth = 0usize;
    for item in corpus {
        if item
            .metadata
            .tags
            .iter()
            .any(|t| t == &type_tag("synthesis"))
            && synthesis_depth(item).is_none()
        {
            malformed_depth += 1;
        }
    }

    let Some(prev_depth) = depth.checked_sub(1) else {
        return ClusterSelection {
            malformed_depth,
            ..Default::default()
        };
    };

    let mut groups: HashMap<(String, String), Vec<&MemoryItem>> = HashMap::new();
    for item in corpus {
        if item.metadata.topic == HOLD_TOPIC {
            continue;
        }
        if item.metadata.tags.iter().any(|t| t == CONFLICT_HOLD_TAG) {
            continue;
        }
        // spec-08 R12: a condensation is the terminal form of an evicted
        // body — never a cluster member. Without this guard the lane would
        // happily cluster condensations sharing a leftover concept, since
        // `run_synthesis` reads the corpus directly (it does not go through
        // `consolidate.rs`'s snapshot exclusion).
        if crate::condense::is_condensation(item) {
            continue;
        }
        if synthesis_depth(item) != Some(prev_depth) {
            continue;
        }
        if depth == 1
            && item
                .metadata
                .tags
                .iter()
                .any(|t| t == "type:activity" || t == "type:note")
        {
            continue;
        }
        for concept in extract_concepts(&item.content, &[]) {
            groups
                .entry((item.metadata.topic.clone(), concept))
                .or_default()
                .push(item);
        }
    }

    let mut too_common = 0usize;
    let mut candidates: Vec<((String, String), Vec<&MemoryItem>)> = Vec::new();
    for (key, members) in groups {
        if members.len() < MIN_CLUSTER_SIZE {
            continue;
        }
        if members.len() > MAX_CLUSTER_SIZE {
            too_common += 1;
            continue;
        }
        candidates.push((key, members));
    }

    // R4 order: bigrams (concept contains '_') before unigrams, then member
    // count desc, then (topic, concept) asc — a deterministic total order
    // regardless of the corpus's input order.
    candidates.sort_by(|a, b| {
        let a_bigram = a.0.1.contains('_');
        let b_bigram = b.0.1.contains('_');
        b_bigram
            .cmp(&a_bigram)
            .then_with(|| b.1.len().cmp(&a.1.len()))
            .then_with(|| a.0.cmp(&b.0))
    });

    let mut selected: Vec<Cluster> = Vec::new();
    let mut overlapping = 0usize;
    for ((topic, concept), members) in candidates {
        let member_keys: HashSet<&str> = members.iter().map(|m| m.key.as_str()).collect();
        let is_overlapping = selected.iter().any(|sel: &Cluster| {
            let sel_keys: HashSet<&str> = sel.members.iter().map(|m| m.key.as_str()).collect();
            let inter = member_keys.intersection(&sel_keys).count();
            let union = member_keys.union(&sel_keys).count();
            let jaccard = if union == 0 {
                0.0
            } else {
                inter as f64 / union as f64
            };
            jaccard >= CLUSTER_OVERLAP_JACCARD
        });
        if is_overlapping {
            overlapping += 1;
            continue;
        }
        let mut sorted_members: Vec<MemoryItem> = members.into_iter().cloned().collect();
        sorted_members.sort_by(|a, b| a.key.cmp(&b.key));
        selected.push(Cluster {
            topic,
            concept,
            depth,
            members: sorted_members,
        });
    }

    ClusterSelection {
        clusters: selected,
        too_common,
        overlapping,
        malformed_depth,
    }
}

// ---------------------------------------------------------------------------
// R5 — key
// ---------------------------------------------------------------------------

/// The deterministic key a cluster's synthesis is written under. If a
/// **live** item already exists at this key, [`crate::memory::AgentMemory::
/// run_synthesis`] skips the cluster (counted `skipped_existing`) rather
/// than overwriting it — a synthesis is written once; revising it is a
/// future supersession stage's job.
pub fn synthesis_key(c: &Cluster) -> String {
    format!("synthesis/{}/d{}/{}", c.topic, c.depth, c.concept)
}

// ---------------------------------------------------------------------------
// R6 — the synthesiser seam
// ---------------------------------------------------------------------------

/// A model's (or a test mock's) proposed generalisation over a cluster's
/// members, before code validates it.
#[derive(Debug, Clone)]
pub struct SynthesisDraft {
    pub content: String,
    pub cites: Vec<String>,
}

/// The outcome of asking a [`ClusterSynthesiser`] about one cluster.
#[derive(Debug, Clone)]
pub enum SynthesisAttempt {
    Draft(SynthesisDraft),
    /// spec-39 R4: the pass budget/deadline refused the call — nothing was attempted, so this is
    /// NOT a decline and NOT a failure.
    Skipped,
    Declined,
    CallFailed(String),
    Unparseable,
}

/// Produces (or declines to produce) a synthesis for one cluster. Code
/// picks the cluster; the synthesiser only words and cites it — see the
/// module doc's "What this module is not" note. Implemented by
/// `LlmEnhancer` (`llm` feature, `llm/validator.rs`) and by test mocks.
#[async_trait::async_trait]
pub trait ClusterSynthesiser: Send + Sync {
    async fn synthesise_cluster(&self, cluster: &Cluster) -> SynthesisAttempt;
}

// ---------------------------------------------------------------------------
// R7 — write-time validation
// ---------------------------------------------------------------------------

/// Why [`validate_draft`] rejected a draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    TooFewCitations,
    CitationOutsideCluster,
    DepthExceeded,
    ContentLength,
}

/// Validate `draft` against `cluster` and, on success, build the
/// [`MemoryItem`] to write. Pure: no store, no I/O — callers persist the
/// result through `AgentMemory::store_insight` (G6), never the raw
/// record-write path used elsewhere in `consolidate.rs`.
///
/// Rules, in order (the first violated rule decides the outcome):
/// 1. Dedupe `draft.cites`.
/// 2. Any cite that is not a member key of `cluster` rejects the **whole**
///    draft with [`RejectReason::CitationOutsideCluster`] — a model that
///    invents one key has not read the others either.
/// 3. Fewer than [`MIN_CITATIONS`] distinct cites ->
///    [`RejectReason::TooFewCitations`] (covers zero citations and a single
///    item).
/// 4. `cluster.depth > MAX_SYNTHESIS_DEPTH`, or any cited member whose
///    [`synthesis_depth`] is not exactly `cluster.depth - 1`, ->
///    [`RejectReason::DepthExceeded`] — the R3 depth rule, enforced again
///    here independently of [`select_clusters`] (R3-C).
/// 5. Trimmed content length outside `[MIN_SYNTHESIS_CHARS,
///    MAX_SYNTHESIS_CHARS]` -> [`RejectReason::ContentLength`].
pub fn validate_draft(
    draft: &SynthesisDraft,
    cluster: &Cluster,
) -> Result<MemoryItem, RejectReason> {
    let mut cites: Vec<String> = Vec::new();
    for c in &draft.cites {
        if !cites.contains(c) {
            cites.push(c.clone());
        }
    }

    let member_keys: HashSet<&str> = cluster.members.iter().map(|m| m.key.as_str()).collect();
    if cites.iter().any(|c| !member_keys.contains(c.as_str())) {
        return Err(RejectReason::CitationOutsideCluster);
    }

    if cites.len() < MIN_CITATIONS {
        return Err(RejectReason::TooFewCitations);
    }

    if cluster.depth > MAX_SYNTHESIS_DEPTH {
        return Err(RejectReason::DepthExceeded);
    }
    for cite in &cites {
        let member = cluster
            .members
            .iter()
            .find(|m| &m.key == cite)
            .expect("cite was checked against member_keys above");
        if synthesis_depth(member) != Some(cluster.depth - 1) {
            return Err(RejectReason::DepthExceeded);
        }
    }

    let content = draft.content.trim();
    let len = content.chars().count();
    if !(MIN_SYNTHESIS_CHARS..=MAX_SYNTHESIS_CHARS).contains(&len) {
        return Err(RejectReason::ContentLength);
    }

    let mut sorted_cites = cites.clone();
    sorted_cites.sort();
    let mut tags: Vec<String> = Vec::with_capacity(3 + sorted_cites.len());
    tags.push(type_tag("synthesis"));
    tags.push(format!("{DEPTH_TAG_PREFIX}{}", cluster.depth));
    tags.push(format!("{CONCEPT_TAG_PREFIX}{}", cluster.concept));
    for cite in &sorted_cites {
        tags.push(format!("{CITES_TAG_PREFIX}{cite}"));
    }

    let metadata = Metadata {
        topic: cluster.topic.clone(),
        related_topics: vec![],
        tags,
        scope: MemoryScope::Topic(cluster.topic.clone()),
        timestamp: Utc::now(),
        importance: SYNTHESIS_IMPORTANCE,
    };

    Ok(MemoryItem {
        key: synthesis_key(cluster),
        content: content.to_string(),
        metadata,
    })
}

// ---------------------------------------------------------------------------
// R9 — counters
// ---------------------------------------------------------------------------

/// Every outcome of every [`crate::memory::AgentMemory::run_synthesis`]
/// call, in exactly one counter. Invariant: `attempted == written +
/// declined + call_failures + unparseable + rejected_citations +
/// rejected_depth + rejected_content + write_failures`.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SynthesisReport {
    pub clusters_found: usize,
    pub attempted: usize,
    pub written: usize,
    pub declined: usize,
    /// spec-39 R4: clusters whose call was refused by the pass budget/deadline (not attempted).
    pub skipped_budget: usize,
    pub call_failures: usize,
    pub unparseable: usize,
    /// [`RejectReason::TooFewCitations`] + [`RejectReason::CitationOutsideCluster`].
    pub rejected_citations: usize,
    pub rejected_depth: usize,
    pub rejected_content: usize,
    pub write_failures: usize,
    pub skipped_existing: usize,
    pub clusters_deferred: usize,
    pub concepts_too_common: usize,
    pub clusters_overlapping: usize,
    pub malformed_depth: usize,
    pub written_keys: Vec<String>,
}
