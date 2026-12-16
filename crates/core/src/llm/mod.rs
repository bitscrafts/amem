//! Optional LLM integration for Layer 3 conflict validation in
//! `consolidate.rs`.

//!
//! This module is only compiled with the `llm` cargo feature.  It provides:
//!
//! - [`LlmConfig`] — connection parameters for an Ollama-compatible endpoint,
//!   loadable from a `llm-config.json` file in the memory data directory.
//! - [`OllamaClient`] — a minimal `reqwest`-based HTTP client that posts to
//!   `POST /api/generate` with `"format": "json"` to force valid JSON output.
//! - [`validator`] sub-module — the [`validator::LlmEnhancer`] type wired
//!   into `consolidate()`.
//!
//! The `llm` feature is purely additive: removing it produces zero behaviour
//! change in Layer 1 (Jaccard) and Layer 2 (cosine) consolidation logic.

pub mod prompts;
pub mod validator;
include!("llm_parts/part01.rs");
include!("llm_parts/part02.rs");
include!("llm_parts/part03.rs");
include!("llm_parts/part04.rs");
