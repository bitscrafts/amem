//! LLM-based conflict validation for `consolidate.rs`'s Layer 3 pipeline.

// The crate-wide Error enum has a large variant (redb::TransactionError).
// Fixing requires boxing in error.rs — deferred to a cross-cutting clean-up.
#![allow(clippy::result_large_err)]
//!
//! Provides:
//! - [`PairValidator`] — async trait for validating a `(MemoryItem, MemoryItem)`
//!   pair and producing an optional result `T`.
//! - [`ConflictValidator`] — concrete implementation using [`super::OllamaClient`].
//! - [`ConsolidationEnhancer`] — trait consumed by `consolidate()` to validate
//!   all candidate conflict pairs collected during the consolidation pass.
//! - [`LlmEnhancer`] — concrete implementation wrapping [`ConflictValidator`]
//!   with bounded concurrency via `tokio::sync::Semaphore` and call-count
//!   tracking via `std::sync::atomic::AtomicUsize`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::Semaphore;

use crate::llm::prompts::{
    CONFLICT_SYSTEM, MERGE_SYSTEM, SYNTHESIS_SYSTEM, render_conflict_prompt, render_merge_prompt,
    render_synthesis_prompt,
};
use crate::llm::{LlmConfig, OllamaClient};
use crate::synthesis::{Cluster, ClusterSynthesiser, SynthesisAttempt, SynthesisDraft};
use crate::types::{ConflictResolutionPlan, MemoryItem, MergedContent};

// ---------------------------------------------------------------------------
// PairValidator trait
// ---------------------------------------------------------------------------

/// Async validator for a `(MemoryItem, MemoryItem)` candidate pair.
///
/// Generic over the output type `T` so the same trait can be reused for
/// different validation tasks (e.g. duplicate detection, conflict analysis).
#[async_trait]
pub trait PairValidator<T>: Send + Sync {
    /// Validate the pair `(a, b)`.  Returns `Some(result)` on success,
    /// `None` if the pair should be skipped (e.g. LLM call failed, or the
    /// LLM returned unparseable JSON).
    async fn validate(&self, a: &MemoryItem, b: &MemoryItem) -> Option<T>;
}

/// Why a single pair produced no [`ConflictResolutionPlan`].
///
/// The old `Option`-returning path collapsed both of these into `None`, which
/// is how a wholly broken validation night became indistinguishable from a
/// clean one (register C22/C31). They are kept apart so the report can say
/// *which* kind of failure happened.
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
        self.pairs_sent > 0 && self.plans.is_empty()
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

/// Validates a `(MemoryItem, MemoryItem)` pair using the Ollama LLM to
/// determine whether a lexical-heuristic conflict is genuine.
pub struct ConflictValidator {
    client: Arc<OllamaClient>,
}

impl ConflictValidator {
    /// Construct a validator backed by `config`.
    pub fn new(config: LlmConfig) -> crate::error::Result<Self> {
        Ok(Self {
            client: Arc::new(OllamaClient::new(config)?),
        })
    }

    /// Validate a pair, preserving **why** no verdict came back.
    ///
    /// This is the C22 seam: [`PairValidator::validate`] maps both failure
    /// kinds to `None`, so a batch in which every call failed looks exactly
    /// like a batch in which every pair was judged. Callers that need the
    /// distinction (the enhancer, and through it the report) use this.
    pub async fn validate_detailed(
        &self,
        a: &MemoryItem,
        b: &MemoryItem,
    ) -> Result<ConflictResolutionPlan, PairFailure> {
        let user = render_conflict_prompt(&a.key, &a.content, &b.key, &b.content);
        match self.client.complete_json(CONFLICT_SYSTEM, &user).await {
            // Transport/HTTP failure (already retried inside the client).
            Err(_) => Err(PairFailure::CallFailed),
            // Call succeeded, but no JSON object could be extracted from it —
            // including the C31 case of an empty body from a
            // reasoning-model token-budget truncation.
            Ok(None) => Err(PairFailure::Unparseable),
            // Parseable JSON that is missing required fields is equally
            // "the model did not give us a usable verdict".
            Ok(Some(json)) => ConflictResolutionPlan::from_json(&a.key, &b.key, &json)
                .ok_or(PairFailure::Unparseable),
        }
    }
}

#[async_trait]
impl PairValidator<ConflictResolutionPlan> for ConflictValidator {
    async fn validate(&self, a: &MemoryItem, b: &MemoryItem) -> Option<ConflictResolutionPlan> {
        self.validate_detailed(a, b).await.ok()
    }
}

// ---------------------------------------------------------------------------
// MergeSynthesiser
// ---------------------------------------------------------------------------

/// Synthesises a merged [`MergedContent`] from two [`MemoryItem`]s that the
/// LLM conflict validator has recommended merging.
///
/// A single sequential LLM call is made per pair (no semaphore needed —
/// merges are few and sequential by design, matching the single-writer
/// constraint documented in `consolidate.rs`).
pub struct MergeSynthesiser {
    client: Arc<OllamaClient>,
}

impl MergeSynthesiser {
    /// Construct a synthesiser backed by `config`.
    pub fn new(config: LlmConfig) -> crate::error::Result<Self> {
        Ok(Self {
            client: Arc::new(OllamaClient::new(config)?),
        })
    }

    /// Call the LLM to synthesise merged content for items `a` and `b`.
    ///
    /// `explanation` is the conflict-analysis rationale from the
    /// [`ConflictResolutionPlan`] that recommended this merge, providing
    /// context to the merge prompt.
    ///
    /// Returns `None` if the LLM call fails or returns unparseable JSON —
    /// callers should treat `None` as a graceful skip (no merge performed).
    pub async fn synthesise(
        &self,
        a: &MemoryItem,
        b: &MemoryItem,
        explanation: &str,
    ) -> Option<MergedContent> {
        let user = render_merge_prompt(
            &a.key,
            &a.content,
            &b.key,
            &b.content,
            explanation,
        );
        let json = self.client.complete_json(MERGE_SYSTEM, &user).await.ok()??;
        MergedContent::from_json(&a.key, &b.key, &json)
    }

    /// spec-07 R13: one [`super::OllamaClient::complete_json`] call for
    /// `cluster`, mapped to a [`SynthesisAttempt`]. Unlike [`Self::synthesise`]
    /// (which erases the call-failed/unparseable distinction with `.ok()??`
    /// — see `synthesis_attempt_from_json`'s doc comment for why this path
    /// does not copy that), every outcome here is distinguishable: the
    /// caller (`crate::synthesis::run_synthesis` via [`LlmEnhancer`]) counts
    /// each one separately (R9).
    pub async fn synthesise_cluster(&self, cluster: &Cluster) -> SynthesisAttempt {
        let user = render_synthesis_prompt(cluster);
        match self.client.complete_json(SYNTHESIS_SYSTEM, &user).await {
            Err(e) => SynthesisAttempt::CallFailed(e.to_string()),
            Ok(None) => SynthesisAttempt::Unparseable,
            Ok(Some(json)) => synthesis_attempt_from_json(&json),
        }
    }
}

// ---------------------------------------------------------------------------
// spec-07 (register C39 stage 6): synthesis reply mapping (R13)
// ---------------------------------------------------------------------------

/// Map one `complete_json` reply to a [`SynthesisAttempt`], per the R13
/// mapping table: `{"pattern": false}` -> `Declined`; `{"pattern": true,
/// "synthesis": <string>, "cites": [<string>, ...]}` -> `Draft`; any other
/// shape (missing `pattern`, `pattern` not a bool, missing/non-string
/// `synthesis`, missing `cites`, `cites` not an array of strings) ->
/// `Unparseable`. Never trusts citations or content beyond extracting them —
/// `crate::synthesis::validate_draft` owns that (G7).
fn synthesis_attempt_from_json(json: &serde_json::Value) -> SynthesisAttempt {
    let Some(obj) = json.as_object() else {
        return SynthesisAttempt::Unparseable;
    };
    match obj.get("pattern").and_then(|v| v.as_bool()) {
        Some(false) => return SynthesisAttempt::Declined,
        Some(true) => {}
        _ => return SynthesisAttempt::Unparseable,
    }
    let Some(content) = obj.get("synthesis").and_then(|v| v.as_str()) else {
        return SynthesisAttempt::Unparseable;
    };
    let Some(cites_arr) = obj.get("cites").and_then(|v| v.as_array()) else {
        return SynthesisAttempt::Unparseable;
    };
    let mut cites = Vec::with_capacity(cites_arr.len());
    for c in cites_arr {
        match c.as_str() {
            Some(s) => cites.push(s.to_string()),
            None => return SynthesisAttempt::Unparseable,
        }
    }
    SynthesisAttempt::Draft(SynthesisDraft {
        content: content.to_string(),
        cites,
    })
}

// ---------------------------------------------------------------------------
// ConsolidationEnhancer trait
// ---------------------------------------------------------------------------

/// Trait consumed by [`crate::consolidate::consolidate`] to validate a batch
/// of candidate conflict pairs collected during the consolidation pass and
/// (optionally) synthesise merged content for pairs whose recommended
/// action is `"merge"`.
///
/// The trait is object-safe (all methods take `&self`).
#[async_trait]
pub trait ConsolidationEnhancer: Send + Sync {
    /// Validate `candidates` (each is a pair of live [`MemoryItem`]s flagged
    /// by the lexical conflict detector).
    ///
    /// Returns a [`ValidationOutcome`] carrying the plans, the false-positive
    /// count, and the per-class failure counts. The failure counts are the
    /// point (register C22): a batch in which nothing was judged must be
    /// distinguishable from a batch in which everything was judged clean.
    async fn validate_conflicts(
        &self,
        candidates: &[(MemoryItem, MemoryItem)],
    ) -> ValidationOutcome;

    /// Synthesise merged content for a `(a, b)` pair whose conflict plan
    /// recommended `"merge"`.
    ///
    /// `explanation` is the LLM's rationale from the original conflict
    /// validation plan, used as context in the merge prompt.
    ///
    /// Returns `None` if the LLM call fails or returns unparseable JSON —
    /// the merge is silently skipped (graceful degradation).
    async fn synthesise_merge(
        &self,
        a: &MemoryItem,
        b: &MemoryItem,
        explanation: &str,
    ) -> Option<MergedContent>;

    /// Total number of LLM API calls made so far by this enhancer instance.
    fn calls_made(&self) -> usize;
}

// ---------------------------------------------------------------------------
// LlmEnhancer
// ---------------------------------------------------------------------------

/// Concrete [`ConsolidationEnhancer`] implementation.
///
/// Uses a `Semaphore` to bound the number of concurrent Ollama calls to
/// `LlmConfig::max_concurrent`, and an `AtomicUsize` to count total calls.
/// Also owns a [`MergeSynthesiser`] for the `synthesise_merge` step (called
/// sequentially for each "merge" plan, so no extra semaphore is needed).
pub struct LlmEnhancer {
    validator: Arc<ConflictValidator>,
    /// Synthesiser for the "merge" action in apply_plans.
    synthesiser: Arc<MergeSynthesiser>,
    semaphore: Arc<Semaphore>,
    calls: Arc<AtomicUsize>,
}

impl LlmEnhancer {
    /// Construct a new enhancer from `config`.
    ///
    /// Returns an error only if the underlying HTTP client cannot be built
    /// (unusual; typically a TLS/timeout configuration issue).
    pub fn new(config: LlmConfig) -> crate::error::Result<Self> {
        let max_concurrent = config.max_concurrent;
        Ok(Self {
            validator: Arc::new(ConflictValidator::new(config.clone())?),
            synthesiser: Arc::new(MergeSynthesiser::new(config)?),
            semaphore: Arc::new(Semaphore::new(max_concurrent)),
            calls: Arc::new(AtomicUsize::new(0)),
        })
    }
}

#[async_trait]
impl ConsolidationEnhancer for LlmEnhancer {
    async fn validate_conflicts(
        &self,
        candidates: &[(MemoryItem, MemoryItem)],
    ) -> ValidationOutcome {
        // Spawn one task per candidate pair, bounded by the semaphore.
        let mut handles = Vec::with_capacity(candidates.len());
        for (a, b) in candidates {
            let validator = Arc::clone(&self.validator);
            let semaphore = Arc::clone(&self.semaphore);
            let calls = Arc::clone(&self.calls);
            let a = a.clone();
            let b = b.clone();
            let handle = tokio::spawn(async move {
                // Acquire a concurrency slot — drops when permit goes out of scope.
                let _permit = semaphore.acquire().await.ok()?;
                calls.fetch_add(1, Ordering::Relaxed);
                // `validate_detailed` keeps the failure class instead of
                // erasing it to `None` (register C22).
                Some(validator.validate_detailed(&a, &b).await)
            });
            handles.push(handle);
        }

        let mut outcome = ValidationOutcome {
            pairs_sent: candidates.len(),
            ..Default::default()
        };
        for handle in handles {
            // A join error (panic in the task) or a failed semaphore acquire
            // is a call-level failure, not a clean judgement.
            match handle.await {
                Ok(Some(Ok(plan))) => {
                    if !plan.is_real_conflict {
                        outcome.false_positives += 1;
                    }
                    outcome.plans.push(plan);
                }
                Ok(Some(Err(PairFailure::Unparseable))) => outcome.unparseable += 1,
                // CallFailed, or the task never produced a result at all.
                _ => outcome.call_failures += 1,
            }
        }

        outcome
    }

    async fn synthesise_merge(
        &self,
        a: &MemoryItem,
        b: &MemoryItem,
        explanation: &str,
    ) -> Option<MergedContent> {
        // Single sequential call — no semaphore needed (merges are few).
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.synthesiser.synthesise(a, b, explanation).await
    }

    fn calls_made(&self) -> usize {
        self.calls.load(Ordering::Relaxed)
    }
}

// ---------------------------------------------------------------------------
// spec-07 (register C39 stage 6): ClusterSynthesiser for LlmEnhancer (R13)
// ---------------------------------------------------------------------------

#[async_trait]
impl ClusterSynthesiser for LlmEnhancer {
    async fn synthesise_cluster(&self, cluster: &Cluster) -> SynthesisAttempt {
        // Sequential by construction (`AgentMemory::run_synthesis` awaits one
        // call at a time), so — like `synthesise_merge` above — no semaphore
        // permit is taken here.
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.synthesiser.synthesise_cluster(cluster).await
    }
}

#[cfg(test)]
mod synthesis_reply_tests {
    use super::synthesis_attempt_from_json;
    use crate::synthesis::SynthesisAttempt;
    use serde_json::json;

    /// R13: the four reply shapes named in the spec's TDD table map to the
    /// four distinct outcomes.
    #[test]
    fn the_llm_reply_maps_to_an_attempt() {
        assert!(matches!(
            synthesis_attempt_from_json(&json!({"pattern": false})),
            SynthesisAttempt::Declined
        ));

        match synthesis_attempt_from_json(&json!({
            "pattern": true,
            "synthesis": "the shared generalisation",
            "cites": ["a", "b", "c"],
        })) {
            SynthesisAttempt::Draft(draft) => {
                assert_eq!(draft.content, "the shared generalisation");
                assert_eq!(draft.cites, vec!["a", "b", "c"]);
            }
            other => panic!("expected Draft, got {other:?}"),
        }

        assert!(matches!(
            synthesis_attempt_from_json(&json!({
                "pattern": true,
                "synthesis": "missing cites entirely",
            })),
            SynthesisAttempt::Unparseable
        ));

        assert!(matches!(
            synthesis_attempt_from_json(&json!({
                "pattern": true,
                "synthesis": "cites is not an array",
                "cites": "a,b,c",
            })),
            SynthesisAttempt::Unparseable
        ));
    }
}
