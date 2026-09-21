//! Hybrid retrieval fusion: Reciprocal Rank Fusion (RRF) across multiple
//! ranked result lists (BM25 from [`crate::fulltext::FulltextIndex`],
//! vector similarity from [`crate::vector::VectorBackend`], and
//! graph-expanded vector similarity from [`crate::graph::ConceptGraph`]),
//! plus a temporal decay multiplier applied on top of the fused score.
//!
//! Matches `PLAN.md`'s "Retrieval fusion" row: "Reciprocal Rank Fusion
//! (BM25 + vector + graph-expanded vector) + temporal decay multiplier —
//! Matches GraphRAG hybrid findings (+11% NDCG vs vector-only)".
//!
//! ## Reciprocal Rank Fusion
//!
//! For each ranked list, an item's contribution to the fused score is
//! `1 / (k + rank)`, where `rank` is its 1-indexed position in that list
//! (items absent from a list contribute 0 from it). An item's final RRF
//! score is the sum of its contributions across all lists it appears in.
//! `k` (typically `60.0`, per the original RRF paper — see
//! `docs/agent-memory/references.md`) dampens the influence of any single
//! list's exact rank ordering, especially for high ranks.
//!
//! ## Temporal decay
//!
//! [`temporal_decay_multiplier`] computes an exponential decay factor
//! `0.5 ^ (age_days / half_life_days)` from an item's `timestamp` to "now",
//! intended to be multiplied into a fused RRF score before final ranking
//! (older items rank lower, all else equal) — this is the same half-life
//! model [`crate::consolidate::ConsolidateOptions::half_life_days`] uses
//! for archival decisions, applied here at query time instead of at
//! consolidation time.

use chrono::{DateTime, Utc};
use std::collections::HashMap;

/// Fuse multiple ranked result lists (`(key, score)` pairs, each list
/// independently sorted by descending relevance — the `f64` scores
/// themselves are ignored, only rank order matters for RRF) into a single
/// ranked list of `(key, fused_score)` pairs sorted by descending
/// `fused_score`.
///
/// `k` is the RRF damping constant (typically `60.0`). See the module doc
/// comment's "Reciprocal Rank Fusion" section for the formula.
pub fn reciprocal_rank_fusion(rankings: &[Vec<(String, f64)>], k: f64) -> Vec<(String, f64)> {
    let mut scores: HashMap<String, f64> = HashMap::new();

    for ranking in rankings {
        for (rank, (key, _score)) in ranking.iter().enumerate() {
            // rank is 0-indexed from the iterator; RRF uses 1-indexed rank.
            let contribution = 1.0 / (k + (rank + 1) as f64);
            *scores.entry(key.clone()).or_insert(0.0) += contribution;
        }
    }

    let mut result: Vec<(String, f64)> = scores.into_iter().collect();
    // Sort by descending fused score, tie-broken by ascending key. The key
    // tie-break makes the ordering a deterministic total order — without
    // it, exactly-tied scores would inherit `HashMap`'s per-process random
    // iteration order, so the same corpus could rank differently across
    // process restarts (violating the persistence acceptance invariant:
    // identical top-k before and after a restart).
    result.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    result
}

/// Exponential temporal decay multiplier for an item last touched at
/// `timestamp`, with a given `half_life_days`. Returns `1.0` for an item
/// with `timestamp == now`, decaying toward `0.0` as age grows, halving
/// every `half_life_days`.
///
/// See the module doc comment's "Temporal decay" section for the formula.
/// Intended to be multiplied into a fused RRF score (from
/// [`reciprocal_rank_fusion`]) before final result ordering in
/// `AgentMemory::retrieve_semantic`/`retrieve_related`.
pub fn temporal_decay_multiplier(timestamp: DateTime<Utc>, half_life_days: f64) -> f64 {
    let age_secs = (Utc::now() - timestamp).num_seconds();
    // Clamp to >= 0.0 to handle minor clock skew where timestamp is slightly in the future.
    let age_days = (age_secs as f64 / 86400.0).max(0.0);
    0.5_f64.powf(age_days / half_life_days)
}

/// spec-03 part 2: the decay half-life in days for this item's kind.
///
/// One global half-life meant a `type:rule` and a `type:activity` row decayed
/// identically. This maps the item's `type:` tag to a ladder value; an absent
/// or unrecognised kind falls back to `default_half_life`, so untagged items
/// decay **exactly** as they did before (the ladder is opt-in by tagging).
///
/// `MemoryScope::Global` items get their ladder value doubled: promotion to
/// global scope was a deliberate act and should buy longevity.
pub fn half_life_for(item: &crate::types::MemoryItem, default_half_life: f64) -> f64 {
    const PREFIX: &str = crate::types::TYPE_TAG_PREFIX;
    let kind = item
        .metadata
        .tags
        .iter()
        .find(|t| t.starts_with(PREFIX))
        .map(|t| t[PREFIX.len()..].to_string());
    let h = match kind.as_deref() {
        Some("rule") | Some("decision") | Some("architecture") | Some("spec") | Some("strategy") => {
            365.0
        }
        Some("synthesis") | Some("summary") => 180.0,
        Some("finding")
        | Some("insight")
        | Some("research")
        | Some("review")
        | Some("paper")
        | Some("doc")
        | Some("experiment") => 90.0,
        Some("fix") | Some("incident") | Some("task") | Some("validation") | Some("benchmark")
        | Some("ops") => 45.0,
        Some("activity") | Some("note") => 14.0,
        _ => default_half_life,
    };
    if matches!(item.metadata.scope, crate::types::MemoryScope::Global) {
        h * 2.0
    } else {
        h
    }
}

/// spec-03 part 2: the query-time decay floor for this item's kind.
///
/// The same multiplier that archives also multiplied the query-time score, so
/// a 180-day-old item ranked at ×0.0146 — unretrievable long before it was
/// archived. The floor keeps recency meaningful without erasing: durable kinds
/// (rules, decisions, architecture, specs, strategy) keep at least 30% of their
/// score forever, everything else at least 10%.
pub fn query_decay_floor(item: &crate::types::MemoryItem) -> f64 {
    const PREFIX: &str = crate::types::TYPE_TAG_PREFIX;
    let is_rule = item
        .metadata
        .tags
        .iter()
        .find(|t| t.starts_with(PREFIX))
        .map(|t| {
            matches!(
                &t[PREFIX.len()..],
                "rule" | "decision" | "architecture" | "spec" | "strategy"
            )
        })
        .unwrap_or(false);
    if is_rule {
        0.3
    } else {
        0.1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{MemoryScope, Metadata, MemoryItem};
    use chrono::Duration;

    #[test]
    fn test_rrf_single_list() {
        let rankings = vec![vec![
            ("a".to_string(), 1.0),
            ("b".to_string(), 0.5),
            ("c".to_string(), 0.1),
        ]];
        let result = reciprocal_rank_fusion(&rankings, 60.0);
        assert_eq!(result[0].0, "a");
        assert!(result[0].1 > result[1].1);
    }

    #[test]
    fn test_rrf_two_lists_fusion() {
        // "a" ranked 1st in list1, "b" ranked 1st in list2 — both tied.
        let rankings = vec![
            vec![("a".to_string(), 1.0), ("b".to_string(), 0.5)],
            vec![("b".to_string(), 1.0), ("a".to_string(), 0.5)],
        ];
        let result = reciprocal_rank_fusion(&rankings, 60.0);
        // Both have equal rank 1 and 2 from each list — scores should be equal.
        assert!((result[0].1 - result[1].1).abs() < 1e-10);
    }

    #[test]
    fn test_rrf_empty_input() {
        let result = reciprocal_rank_fusion(&[], 60.0);
        assert!(result.is_empty());
    }

    #[test]
    fn test_rrf_item_appearing_in_both_lists_scores_higher() {
        // "shared" appears in both lists; "solo" only in one.
        // "shared" should accumulate more score.
        let rankings = vec![
            vec![("shared".to_string(), 1.0), ("solo".to_string(), 0.5)],
            vec![("shared".to_string(), 1.0)],
        ];
        let result = reciprocal_rank_fusion(&rankings, 60.0);
        let shared_score = result.iter().find(|(k, _)| k == "shared").unwrap().1;
        let solo_score = result.iter().find(|(k, _)| k == "solo").unwrap().1;
        assert!(
            shared_score > solo_score,
            "shared item ({shared_score}) should outscore solo item ({solo_score})"
        );
    }

    #[test]
    fn test_temporal_decay_fresh() {
        // A very fresh timestamp should give a multiplier close to 1.0.
        let ts = Utc::now();
        let m = temporal_decay_multiplier(ts, 29.5);
        assert!(m > 0.99, "fresh item multiplier was {m}, expected > 0.99");
    }

    #[test]
    fn test_temporal_decay_half_life() {
        // An item exactly one half-life old should return ~0.5.
        let half_life_days = 7.0;
        let ts = Utc::now() - chrono::Duration::days(7);
        let m = temporal_decay_multiplier(ts, half_life_days);
        // Allow ±1% tolerance for test execution time.
        assert!(
            (m - 0.5).abs() < 0.01,
            "half-life multiplier was {m}, expected ~0.5"
        );
    }

    #[test]
    fn test_temporal_decay_future_timestamp_clamps_to_one() {
        // A timestamp in the near future (clock skew) must not produce a value > 1.0
        // and must not panic. The age clamped to 0 gives 0.5^0 = 1.0.
        let ts = Utc::now() + chrono::Duration::seconds(10);
        let m = temporal_decay_multiplier(ts, 29.5);
        assert!(
            (m - 1.0).abs() < 1e-9,
            "future-ts multiplier was {m}, expected 1.0"
        );
    }
    // -----------------------------------------------------------------
    // spec-03 part 2 — half-life ladder and query-time decay floor.
    // These are RED until `half_life_for` / `query_decay_floor` exist.
    // -----------------------------------------------------------------

    fn item_with(tags: &[&str], scope: MemoryScope) -> MemoryItem {
        MemoryItem {
            key: "k".to_string(),
            content: "c".to_string(),
            metadata: Metadata {
                topic: "t".to_string(),
                related_topics: vec![],
                tags: tags.iter().map(|t| t.to_string()).collect(),
                scope,
                timestamp: Utc::now(),
                importance: 0.5,
            },
        }
    }

    fn topic_scoped(tags: &[&str]) -> MemoryItem {
        item_with(tags, MemoryScope::Topic("t".to_string()))
    }

    /// R1/R2: the ladder, by `type:` tag.
    #[test]
    fn half_life_follows_the_type_ladder() {
        assert_eq!(half_life_for(&topic_scoped(&["type:rule"]), 29.5), 365.0);
        assert_eq!(half_life_for(&topic_scoped(&["type:activity"]), 29.5), 14.0);
        assert_eq!(half_life_for(&topic_scoped(&["type:finding"]), 29.5), 90.0);
        assert_eq!(half_life_for(&topic_scoped(&["type:fix"]), 29.5), 45.0);
        assert_eq!(half_life_for(&topic_scoped(&["type:synthesis"]), 29.5), 180.0);
    }

    /// R2: absent or unknown kinds fall back to the default, so untagged items
    /// decay exactly as they do today.
    #[test]
    fn unknown_and_absent_types_keep_the_default() {
        assert_eq!(half_life_for(&topic_scoped(&[]), 29.5), 29.5);
        assert_eq!(half_life_for(&topic_scoped(&["type:banana"]), 29.5), 29.5);
        // A non-type tag must not be mistaken for a kind.
        assert_eq!(half_life_for(&topic_scoped(&["spec", "sdd"]), 29.5), 29.5);
    }

    /// R3: promotion to Global scope doubles the kind's half-life.
    #[test]
    fn global_scope_doubles_the_half_life() {
        assert_eq!(half_life_for(&topic_scoped(&["type:finding"]), 29.5), 90.0);
        assert_eq!(
            half_life_for(&item_with(&["type:finding"], MemoryScope::Global), 29.5),
            180.0
        );
    }

    /// R5: the query-time decay floor — a rule keeps at least 30% of its score
    /// forever, so a 400-day-old rule is still ranked above zero.
    #[test]
    fn query_decay_has_a_floor() {
        let old = Utc::now() - Duration::days(400);
        let mut it = topic_scoped(&["type:rule"]);
        it.metadata.timestamp = old;
        let h = half_life_for(&it, 29.5);
        let floor = query_decay_floor(&it);
        let decay = floor + (1.0 - floor) * temporal_decay_multiplier(it.metadata.timestamp, h);
        assert!(decay >= 0.3, "a rule's decay must not fall below 0.3; got {decay}");
        assert!(decay > 0.0, "a rule must never decay to nothing");
    }

    /// R5: the floor is lower for other kinds — this pair is what proves the
    /// tier distinction (a single hardcoded floor would pass the first row).
    #[test]
    fn query_decay_floor_is_lower_for_other_kinds() {
        let old = Utc::now() - Duration::days(400);
        let mut it = topic_scoped(&["type:activity"]);
        it.metadata.timestamp = old;
        let floor = query_decay_floor(&it);
        assert!(floor >= 0.1, "floor must be at least 0.1; got {floor}");
        assert!(floor < 0.3, "a non-rule floor must be BELOW the rule floor; got {floor}");
    }
}
