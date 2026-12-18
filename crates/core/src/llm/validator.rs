//! LLM-based conflict validation for `consolidate.rs`'s Layer 3 pipeline.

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

include!("validator_parts/part01.rs");
include!("validator_parts/part02.rs");
include!("validator_parts/part03.rs");
include!("validator_parts/part04.rs");
