// spec-39: ValidationOutcome/PairFailure moved out of part01.rs to stay under the 450-line rule.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairFailure {
    /// The HTTP/LLM call itself failed — network error, timeout, non-2xx
    /// status, or retries exhausted.
    CallFailed,
    /// The call succeeded but the response contained no parseable JSON
    /// object, or the object was missing required fields.
    Unparseable,
}

// ---------------------------------------------------------------------------
// ValidationOutcome
// ---------------------------------------------------------------------------

/// Result of validating a whole batch of candidate pairs (register C22).
///
/// Carries the plans plus the per-class failure counts, so a caller can tell
/// "every pair was judged" apart from "no pair was judged" — a distinction the
/// previous `(Vec<_>, usize)` tuple could not express.
#[derive(Debug, Clone, Default)]
pub struct ValidationOutcome {
    /// One plan per pair the LLM returned a parseable verdict for.
    pub plans: Vec<ConflictResolutionPlan>,
    /// Pairs judged `is_real_conflict == false`.
    pub false_positives: usize,
    /// Number of candidate pairs submitted for validation.
    pub pairs_sent: usize,
    /// Pairs whose LLM call failed outright.
    pub call_failures: usize,
    /// spec-39: pairs refused by the pass budget/deadline (not attempted). They still count in
    /// `pairs_sent` (as sent candidates) but never turn a fully-skipped pass into a total failure.
    pub skipped_budget: usize,
    /// Pairs whose LLM response was not parseable into a plan.
    pub unparseable: usize,
}

impl ValidationOutcome {
    /// Number of pairs a verdict was actually obtained for.
    pub fn verdicts(&self) -> usize {
        self.plans.len()
    }

    /// `true` when at least one pair was submitted and **not one** verdict came
    /// back. The register-C22 failure state: the validator did not work.
    pub fn is_total_failure(&self) -> bool {
        self.pairs_sent > self.skipped_budget && self.plans.is_empty()
    }

    /// Per-class failure counts, for the error message and the report.
    pub fn detail(&self) -> String {
        format!(
            "call_failures={} unparseable={}",
            self.call_failures, self.unparseable
        )
    }
}

// ---------------------------------------------------------------------------
// ConflictValidator
// ---------------------------------------------------------------------------

