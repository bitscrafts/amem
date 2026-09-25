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
//! cue list, similar in spirit to `graph.rs`'s stopword list) within
//! [`NEGATION_WINDOW`] tokens of a shared concept — i.e. one item asserts
//! "X is true" and the other asserts "X is not true" about the same
//! concept(s).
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

/// Negation cues embedded in the detector. Cues are tokenised with the
/// same splitter as the item content and matched as contiguous whole
/// token subsequences of the raw (pre-stoplist) stream — word equality,
/// never substring matching.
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
    /// Detection requires a negation cue to sit within
    /// [`NEGATION_WINDOW`] tokens of a shared concept on exactly one of
    /// the two sides (XOR), suggesting one asserts X while the other
    /// asserts not-X about the same subject.
    pub fn detect(&self, a: &MemoryItem, b: &MemoryItem) -> bool {
        // Step 1: Extract concepts and check for non-empty intersection.
        let concepts_a: HashSet<String> = extract_concepts(&a.content, &a.metadata.tags)
            .into_iter()
            .collect();
        let concepts_b: HashSet<String> = extract_concepts(&b.content, &b.metadata.tags)
            .into_iter()
            .collect();

        let shared: HashSet<String> = concepts_a.intersection(&concepts_b).cloned().collect();
        if shared.len() < MIN_SHARED_CONCEPTS {
            return false;
        }

        // Concept Jaccard gate: reject pairs whose overlap is too thin.
        let union = concepts_a.union(&concepts_b).count();
        let jaccard = shared.len() as f64 / union as f64;
        if jaccard < MIN_CONCEPT_JACCARD {
            return false;
        }

        // Step 2: A negation cue must sit within the window of a shared
        // concept, and on exactly one side (XOR).
        let a_negated = self.negated(&a.content, &shared);
        let b_negated = self.negated(&b.content, &shared);
        a_negated ^ b_negated
    }

    /// Cue scan: a cue "occurs near a shared concept" when the cue —
    /// tokenised with the same splitter as the content and matched as a
    /// contiguous whole-token subsequence (word equality, never a
    /// substring) — sits within [`NEGATION_WINDOW`] tokens of an
    /// occurrence of a shared concept token-sequence.
    fn negated(&self, content: &str, shared: &HashSet<String>) -> bool {
        let tokens = raw_tokens(content);
        let cue_sequences: Vec<Vec<String>> =
            NEGATION_CUES.iter().map(|cue| raw_tokens(cue)).collect();
        for concept in shared {
            let concept_tokens = raw_tokens(concept);
            if concept_tokens.is_empty() {
                continue;
            }
            let len = concept_tokens.len();
            for start in subsequence_positions(&tokens, &concept_tokens) {
                for cue_seq in &cue_sequences {
                    if cue_seq.is_empty() {
                        continue;
                    }
                    for cue_start in subsequence_positions(&tokens, cue_seq) {
                        let cue_len = cue_seq.len();
                        if span_gap(start, len, cue_start, cue_len) <= NEGATION_WINDOW {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    /// Scan `items` for pairwise conflicts (per [`detect`][Self::detect]),
    /// returning the `(key_a, key_b)` candidate pairs that pass every
    /// gate (shared concepts, Jaccard, negation window), capped at
    /// [`MAX_CANDIDATES`] pairs, plus whether the cap was hit (i.e. at
    /// least one candidate was dropped). `O(n^2)` over `items.len()` —
    /// callers (`consolidate.rs`) are expected to pre-filter `items` to a
    /// same-topic or otherwise bounded subset before calling this.
    pub fn scan(&self, items: &[MemoryItem]) -> ScanOutcome {
        let mut pairs = Vec::new();
        let mut capped = false;
        'outer: for i in 0..items.len() {
            for j in (i + 1)..items.len() {
                if pairs.len() >= MAX_CANDIDATES {
                    // Only a further candidate proves the cap was hit;
                    // an exactly-full scan is not "capped".
                    if self.detect(&items[i], &items[j]) {
                        capped = true;
                        break 'outer;
                    }
                    continue;
                }
                if self.detect(&items[i], &items[j]) {
                    pairs.push((items[i].key.clone(), items[j].key.clone()));
                }
            }
        }
        ScanOutcome { pairs, capped }
    }
}

/// Result of [`ConflictDetector::scan`]: the gated candidate pairs plus
/// whether the scan stopped early at [`MAX_CANDIDATES`].
pub struct ScanOutcome {
    /// Candidate `(key_a, key_b)` pairs, at most [`MAX_CANDIDATES`].
    pub pairs: Vec<(String, String)>,
    /// `true` when at least one candidate was dropped because
    /// [`MAX_CANDIDATES`] was reached.
    pub capped: bool,
}

/// Maximum token distance between a negation cue and a shared-concept
/// occurrence for the cue to count as negating that concept (R1).
const NEGATION_WINDOW: usize = 8;

/// Minimum number of concepts two items must share for the pair to even
/// be considered a conflict candidate (R2).
const MIN_SHARED_CONCEPTS: usize = 2;

/// Minimum concept-set Jaccard similarity for a pair to be considered a
/// conflict candidate (R2).
const MIN_CONCEPT_JACCARD: f64 = 0.15;

/// Maximum number of candidate pairs one [`ConflictDetector::scan`] call
/// may return. Bounds the downstream LLM validation cost (R2).
pub const MAX_CANDIDATES: usize = 200;

/// Tokenise `text` exactly like `graph::extract_concepts`'s step 2 but
/// WITHOUT the stopword/length filters: negation cues are scanned on this
/// raw (pre-stoplist) stream, because "not"/"no" are shorter than 4 chars
/// and "never" is a stopword, so the filtered concept stream never yields
/// them.
fn raw_tokens(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_lowercase())
        .collect()
}

/// All start indices where `needle` occurs in `haystack` as a contiguous
/// token subsequence (word-sequence equality).
fn subsequence_positions(haystack: &[String], needle: &[String]) -> Vec<usize> {
    let mut positions = Vec::new();
    if needle.is_empty() || haystack.len() < needle.len() {
        return positions;
    }
    for start in 0..=(haystack.len() - needle.len()) {
        if haystack[start..start + needle.len()] == *needle {
            positions.push(start);
        }
    }
    positions
}

/// Number of tokens strictly between the token spans `[a, a + la)` and
/// `[b, b + lb)` (0 when adjacent or overlapping).
fn span_gap(a: usize, la: usize, b: usize, lb: usize) -> usize {
    if a + la <= b {
        b - (a + la)
    } else if b + lb <= a {
        a.saturating_sub(b + lb)
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{MemoryScope, Metadata};
    use chrono::Utc;

    /// Build a `MemoryItem` with throwaway metadata (only `content` matters
    /// for the detector).
    fn item(key: &str, content: &str) -> MemoryItem {
        MemoryItem {
            key: key.to_string(),
            content: content.to_string(),
            metadata: Metadata {
                topic: "test".to_string(),
                related_topics: vec![],
                tags: vec![],
                scope: MemoryScope::Global,
                timestamp: Utc::now(),
                importance: 0.5,
            },
        }
    }

    /// R1: a cue more than `NEGATION_WINDOW` tokens away from the shared
    /// concept must NOT flag the pair, even though every other gate
    /// (shared concepts, Jaccard) passes and the cue text is present in
    /// the content.
    #[test]
    fn detect_ignores_negation_far_from_shared_concept() {
        let detector = ConflictDetector;
        // Both sides share `pooling`, `scheduler` and `pooling_scheduler`.
        let a = item("a", "pooling scheduler alpha bravo");
        // "never" sits 9 raw tokens before "pooling" (>8 window); the
        // filler words are stopwords/short so the concept set stays
        // {pooling, scheduler, pooling_scheduler}.
        let b = item(
            "b",
            "never that this with from have been will what when pooling scheduler",
        );
        assert!(
            !detector.detect(&a, &b),
            "cue 9 tokens away from the shared concept must not flag the pair"
        );
    }

    /// R1 (positive control): with the identical concept set as
    /// `detect_ignores_negation_far_from_shared_concept`, moving the cue
    /// so it sits immediately before the shared concept must flag the
    /// pair — the window logic must not over-restrict.
    #[test]
    fn detect_matches_negation_within_window_of_shared_concept() {
        let detector = ConflictDetector;
        let a = item("a", "pooling scheduler alpha bravo");
        // Same words as the far-cue case, same concept set
        // {pooling, scheduler, pooling_scheduler} — "never" now sits
        // immediately before "pooling" in the raw token stream.
        let b = item(
            "b",
            "that this with from have been will what when never pooling scheduler",
        );
        assert!(
            detector.detect(&a, &b),
            "cue immediately before the shared concept must flag the pair"
        );
    }
    /// R1 (acceptance test): cue matching must be WORD equality on the
    /// raw token stream. "nothing" contains "not" as a substring, but no
    /// negation cue occurs as a whole token — today's
    /// `contains("not")`-style matching makes this pair a conflict.
    #[test]
    fn detect_does_not_match_cue_as_substring() {
        let detector = ConflictDetector;
        let a = item("a", "pooling scheduler alpha bravo");
        // "nothing" shares concepts with `a` and sits within the window
        // of the shared concept, but it is not the cue word "not".
        let b = item("b", "nothing about pooling scheduler whiskey");
        assert!(
            !detector.detect(&a, &b),
            "a token merely containing a cue substring must not count as a cue"
        );
    }

    /// R2: a pair sharing exactly ONE concept is not a candidate even
    /// with a cue in window. The Jaccard gate is satisfied on both pairs
    /// below, so the shared-concept minimum is the deciding factor.
    #[test]
    fn detect_requires_two_shared_concepts() {
        let detector = ConflictDetector;
        // Concepts: {pooling, alpha, pooling_alpha}.
        let a = item("a", "pooling alpha");
        // Concepts: {pooling} only; cue "never" sits immediately before
        // the shared concept. Jaccard vs `a` = 1/3 >= 0.15.
        let b = item("b", "never pooling");
        assert!(
            !detector.detect(&a, &b),
            "exactly one shared concept must not be a candidate"
        );
        // Positive control: add "alpha" so three concepts are shared
        // (Jaccard 3/5) with the same cue in window — now a candidate.
        let b2 = item("b2", "never pooling alpha");
        assert!(
            detector.detect(&a, &b2),
            "three shared concepts with cue in window must be a candidate"
        );
    }

    /// R2: below `MIN_CONCEPT_JACCARD` the pair is not a candidate even
    /// with two shared concepts and a cue in window.
    #[test]
    fn detect_requires_minimum_jaccard() {
        let detector = ConflictDetector;
        // Shared concepts: {pooling, scheduler}; the bigram
        // `pooling_scheduler` is broken up in `a` (alpha sits between),
        // so exactly two concepts are shared: Jaccard = 2/24 ≈ 0.083.
        let a = item("a", "pooling alpha scheduler bravo charlie delta echo");
        let b = item(
            "b",
            "never pooling scheduler whiskey tango foxtrot golf hotel",
        );
        assert!(
            !detector.detect(&a, &b),
            "Jaccard 2/24 below 0.15 must not be a candidate"
        );
        // Positive control: small concept sets, Jaccard 3/5 = 0.6, same
        // cue in window — now a candidate.
        let a2 = item("a2", "pooling alpha bravo");
        let b2 = item("b2", "never pooling alpha");
        assert!(
            detector.detect(&a2, &b2),
            "Jaccard 0.6 with cue in window must be a candidate"
        );
    }

    /// R2: `scan` stops generating candidates at `MAX_CANDIDATES` and
    /// reports that the cap was hit. The corpus below would yield 225
    /// candidates uncapped (every odd/even pair over 30 items with
    /// identical concept sets and alternating cue polarity).
    #[test]
    fn scan_stops_at_candidate_cap() {
        let detector = ConflictDetector;
        let mut items = Vec::new();
        for i in 0..30 {
            let content = if i % 2 == 0 {
                "process pooling scheduler alpha bravo".to_string()
            } else {
                "not process pooling scheduler alpha bravo".to_string()
            };
            items.push(item(&format!("item-{i}"), &content));
        }
        let result = detector.scan(&items);
        assert_eq!(
            result.pairs.len(),
            MAX_CANDIDATES,
            "scan must return exactly the cap when more candidates exist"
        );
        assert!(
            result.capped,
            "a corpus with more than MAX_CANDIDATES must report capped=true"
        );
    }
}
