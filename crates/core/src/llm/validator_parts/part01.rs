use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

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
        let user = render_merge_prompt(&a.key, &a.content, &b.key, &b.content, explanation);
        let json = self
            .client
            .complete_json(MERGE_SYSTEM, &user)
            .await
            .ok()??;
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

    /// spec-39 R4: `synthesise_merge` with the budget refusal distinguished from a model failure.
    /// The default keeps every existing mock working: `Some` -> `Merged`, `None` -> `Failed`.
    async fn synthesise_merge_status(
        &self,
        a: &MemoryItem,
        b: &MemoryItem,
        explanation: &str,
    ) -> MergeSynthesis {
        match self.synthesise_merge(a, b, explanation).await {
            Some(m) => MergeSynthesis::Merged(m),
            None => MergeSynthesis::Failed,
        }
    }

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
    /// DEF-052 + spec-39: shared call budget / deadline (re-checked inside spawned tasks).
    budget: Arc<CallBudget>,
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
            budget: Arc::new(CallBudget::new()),
        })
    }

    /// DEF-052: install the pass budget. Must be called before any LLM call is made.
    pub fn set_budget(&self, max_calls: Option<usize>, deadline_secs: Option<u64>) {
        self.budget.set(max_calls, deadline_secs);
    }

    /// True when one more LLM call is allowed; on refusal records skipped/deadline and leaves
    /// `calls` untouched (a skipped call is never counted as made).
    fn try_consume_call(&self) -> bool {
        self.budget.try_consume(self.calls.load(Ordering::Relaxed))
    }

    pub fn skipped_llm_calls(&self) -> usize {
        self.budget.skipped()
    }

    pub fn deadline_hit(&self) -> bool {
        self.budget.deadline_hit()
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
        let mut skipped_at_spawn = 0usize;
        for (a, b) in candidates {
            let validator = Arc::clone(&self.validator);
            let semaphore = Arc::clone(&self.semaphore);
            let budget = Arc::clone(&self.budget);
            if !self.try_consume_call() {
                skipped_at_spawn += 1;
                continue;
            }
            self.calls.fetch_add(1, Ordering::Relaxed);
            let a = a.clone();
            let b = b.clone();
            let handle = tokio::spawn(async move {
                // Acquire a concurrency slot — drops when permit goes out of scope.
                let Ok(_permit) = semaphore.acquire().await else {
                    return TaskValidation::Lost;
                };
                // spec-39 R4: the deadline may have passed while waiting for the permit.
                if !budget.deadline_allows() {
                    return TaskValidation::Skipped;
                }
                // `validate_detailed` keeps the failure class instead of
                // erasing it to `None` (register C22).
                TaskValidation::Validated(validator.validate_detailed(&a, &b).await)
            });
            handles.push(handle);
        }

        let mut outcome = ValidationOutcome {
            // spec-35 keeps the published definition: every candidate pair counts as sent, even
            // when the budget refused it; `skipped_budget` records how many were not attempted.
            pairs_sent: candidates.len(),
            skipped_budget: skipped_at_spawn,
            ..Default::default()
        };
        for handle in handles {
            // A join error (panic in the task) or a failed semaphore acquire
            // is a call-level failure, not a clean judgement.
            match handle.await {
                Ok(TaskValidation::Validated(Ok(plan))) => {
                    if !plan.is_real_conflict {
                        outcome.false_positives += 1;
                    }
                    outcome.plans.push(plan);
                }
                Ok(TaskValidation::Validated(Err(PairFailure::Unparseable))) => {
                    outcome.unparseable += 1
                }
                // Deadline refused inside the task: counted as skipped, never as a failure.
                Ok(TaskValidation::Skipped) => outcome.skipped_budget += 1,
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
        match self.synthesise_merge_status(a, b, explanation).await {
            MergeSynthesis::Merged(m) => Some(m),
            MergeSynthesis::Skipped | MergeSynthesis::Failed => None,
        }
    }

    async fn synthesise_merge_status(
        &self,
        a: &MemoryItem,
        b: &MemoryItem,
        explanation: &str,
    ) -> MergeSynthesis {
        // Single sequential call — no semaphore needed (merges are few).
        if !self.try_consume_call() {
            return MergeSynthesis::Skipped;
        }
        self.calls.fetch_add(1, Ordering::Relaxed);
        match self.synthesiser.synthesise(a, b, explanation).await {
            Some(m) => MergeSynthesis::Merged(m),
            None => MergeSynthesis::Failed,
        }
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
        if !self.try_consume_call() {
            // spec-39 R4: budget/deadline refusal is a skip, not a decline.
            return SynthesisAttempt::Skipped;
        }
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.synthesiser.synthesise_cluster(cluster).await
    }
}
