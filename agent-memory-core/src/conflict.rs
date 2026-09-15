//! Polarity/negation-aware conflict detection between memory items,
//! invoked from `consolidate.rs`'s conflict-detection stage.
//!
//! ## Approach
//!
//! Two items are treated as *candidate* conflicts if they share enough
//! lexical overlap to plausibly be "about the same thing" (e.g. share a
//! [`crate::graph::extract_concepts`]-derived concept, or the same
//! `metadata.topic`). Among candidates, a pair is flagged as an actual
//! conflict if exactly one of the two contains an explicit negation cue
//! ("not", "never", "no longer", "isn't", "doesn't", etc. — an embedded
//! cue list, similar in spirit to `graph.rs`'s stopword list) applied to
//! an otherwise-shared predicate/claim — i.e. one item asserts "X is true"
//! and the other asserts "X is not true" about the same concept(s).
//!
//! This is intentionally a lightweight, LLM-free heuristic (consistent
//! with `graph.rs`'s purely lexical concept extraction) — it will have
//! false negatives (semantically contradictory items with no shared
//! negation cue) and occasional false positives (negation used
//! non-contradictorily, e.g. two items both saying "X is not Y" about
//! different `Y`s). `consolidate.rs` treats detected conflicts as
//! *reported*, not auto-resolved, which bounds the cost of both error
//! types.

use std::collections::HashSet;

use crate::graph::extract_concepts;
use crate::types::MemoryItem;

/// Negation cues embedded in the detector. A presence check
/// (`content.to_lowercase().contains(cue)`) is applied to decide polarity.
static NEGATION_CUES: &[&str] = &[
    "not",
    "never",
    "no longer",
    "isn't",
    "doesn't",
    "cannot",
    "can't",
    "won't",
    "wasn't",
    "aren't",
    "don't",
    "didn't",
];

/// Stateless (for now) conflict detector. A struct rather than free
/// functions so it can later hold configuration (e.g. a custom negation
/// cue list, or a similarity-threshold override) without changing the
/// public API shape used by `consolidate.rs`.
pub struct ConflictDetector;

impl ConflictDetector {
    /// Returns `true` if `a` and `b` are judged to be about the same
    /// concept(s) but assert opposing polarity, per the module doc
    /// comment's heuristic.
    ///
    /// Detection requires two conditions both to hold:
    /// 1. The concept sets of `a` and `b` (via [`extract_concepts`]) share
    ///    at least one element — a shared subject.
    /// 2. Exactly one of `a.content` / `b.content` contains a negation cue
    ///    from the embedded [`NEGATION_CUES`] list (XOR: one has a cue, the
    ///    other does not), suggesting one asserts X while the other asserts
    ///    not-X about the same subject.
    pub fn detect(&self, a: &MemoryItem, b: &MemoryItem) -> bool {
        // Step 1: Extract concepts and check for non-empty intersection.
        let concepts_a: HashSet<String> =
            extract_concepts(&a.content, &a.metadata.tags).into_iter().collect();
        let concepts_b: HashSet<String> =
            extract_concepts(&b.content, &b.metadata.tags).into_iter().collect();

        let shared_concepts = concepts_a.intersection(&concepts_b).count();
        if shared_concepts == 0 {
            return false;
        }

        // Step 2: Check negation cues — exactly one item must contain a cue (XOR).
        let a_lower = a.content.to_lowercase();
        let b_lower = b.content.to_lowercase();

        let a_has_cue = NEGATION_CUES.iter().any(|cue| a_lower.contains(cue));
        let b_has_cue = NEGATION_CUES.iter().any(|cue| b_lower.contains(cue));

        // XOR: exactly one has a negation cue.
        a_has_cue ^ b_has_cue
    }

    /// Scan `items` for all pairwise conflicts (per
    /// [`detect`][Self::detect]), returning `(key_a, key_b)` pairs for
    /// every conflicting pair found. `O(n^2)` over `items.len()` — callers
    /// (`consolidate.rs`) are expected to pre-filter `items` to a
    /// same-topic or otherwise bounded subset before calling this.
    pub fn scan(&self, items: &[MemoryItem]) -> Vec<(String, String)> {
        let mut conflicts = Vec::new();
        for i in 0..items.len() {
            for j in (i + 1)..items.len() {
                if self.detect(&items[i], &items[j]) {
                    conflicts.push((items[i].key.clone(), items[j].key.clone()));
                }
            }
        }
        conflicts
    }
}
