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

use crate::llm::prompts::{render_conflict_prompt, render_merge_prompt, CONFLICT_SYSTEM, MERGE_SYSTEM};
use crate::llm::{LlmConfig, OllamaClient};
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
}

#[async_trait]
impl PairValidator<ConflictResolutionPlan> for ConflictValidator {
    async fn validate(&self, a: &MemoryItem, b: &MemoryItem) -> Option<ConflictResolutionPlan> {
        let user = render_conflict_prompt(&a.key, &a.content, &b.key, &b.content);
        let json = self
            .client
            .complete_json(CONFLICT_SYSTEM, &user)
            .await
            .ok()??;
        ConflictResolutionPlan::from_json(&a.key, &b.key, &json)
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
    /// Returns `(plans, false_positives)`:
    /// - `plans` — one [`ConflictResolutionPlan`] per pair where the LLM
    ///   returned a parseable result.
    /// - `false_positives` — count of pairs where `is_real_conflict == false`.
    async fn validate_conflicts(
        &self,
        candidates: &[(MemoryItem, MemoryItem)],
    ) -> (Vec<ConflictResolutionPlan>, usize);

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
    ) -> (Vec<ConflictResolutionPlan>, usize) {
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
                validator.validate(&a, &b).await
            });
            handles.push(handle);
        }

        let mut plans = Vec::new();
        let mut false_positives = 0usize;
        for handle in handles {
            if let Ok(Some(plan)) = handle.await {
                if !plan.is_real_conflict {
                    false_positives += 1;
                }
                plans.push(plan);
            }
        }

        (plans, false_positives)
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
