//! System and user prompt templates for LLM-based conflict validation.
//!
//! These strings are injected into every Ollama API call made by
//! [`super::validator::ConflictValidator`].  Placeholder tokens
//! `{key_a}`, `{key_b}`, `{content_a}`, `{content_b}` are replaced at
//! call time via simple string substitution (no templating library needed).

/// System prompt that instructs the LLM to act as a strict conflict analyst.
pub const CONFLICT_SYSTEM: &str = "\
You are a memory conflict analyst. Validate whether two items genuinely \
contradict each other — most surface-level negation mismatches are false \
positives. Generate a structured resolution plan for real conflicts. \
Output valid JSON only, no prose.";

/// User prompt template for conflict validation.
///
/// Tokens that must be substituted before sending:
/// - `{key_a}`, `{content_a}` — first item
/// - `{key_b}`, `{content_b}` — second item
pub const CONFLICT_USER_TEMPLATE: &str = "\
Item A (key: {key_a}):\n{content_a}\n\n\
Item B (key: {key_b}):\n{content_b}\n\n\
Output JSON: {\"is_real_conflict\": bool, \
\"conflict_type\": \"temporal|contextual|evidential|fundamental|false_positive\", \
\"confidence\": 0.0-1.0, \"explanation\": \"...\", \
\"resolution_options\": [{\"action\": \
\"archive_a|archive_b|merge|tag_conflict|keep_both|mark_conditional|deprecate_a|deprecate_b\", \
\"reasoning\": \"...\"}], \
\"recommended_action\": \"...\", \"auto_resolvable\": bool}";

/// Substitute `{key_a}`, `{key_b}`, `{content_a}`, `{content_b}` into the
/// user prompt template.
pub fn render_conflict_prompt(
    key_a: &str,
    content_a: &str,
    key_b: &str,
    content_b: &str,
) -> String {
    CONFLICT_USER_TEMPLATE
        .replace("{key_a}", key_a)
        .replace("{content_a}", content_a)
        .replace("{key_b}", key_b)
        .replace("{content_b}", content_b)
}

// ---------------------------------------------------------------------------
// Merge synthesis prompts
// ---------------------------------------------------------------------------

/// System prompt for the merge synthesiser.
///
/// Instructs the LLM to act as a knowledge consolidation specialist that
/// produces a single merged item preserving all unique information from
/// both input items.
pub const MERGE_SYSTEM: &str = "\
You are a knowledge consolidation specialist. Given two memory items that \
describe the same concept from complementary angles, write a single merged \
version that preserves all unique information from both. \
Output valid JSON only, no prose.";

/// User prompt template for merge synthesis.
///
/// Tokens that must be substituted before sending:
/// - `{key_a}`, `{content_a}` — first item
/// - `{key_b}`, `{content_b}` — second item
/// - `{explanation}` — conflict analysis explanation from the LLM validator
pub const MERGE_USER_TEMPLATE: &str = "\
Item A (key: {key_a}):\n{content_a}\n\n\
Item B (key: {key_b}):\n{content_b}\n\n\
Context from conflict analysis: {explanation}\n\n\
Output JSON: {\"merged_content\": \"<merged text here>\", \
\"canonical_key\": \"{key_a}\", \
\"tags\": [\"tag1\", \"tag2\"]}";

/// Substitute all tokens into the merge user prompt template.
pub fn render_merge_prompt(
    key_a: &str,
    content_a: &str,
    key_b: &str,
    content_b: &str,
    explanation: &str,
) -> String {
    MERGE_USER_TEMPLATE
        .replace("{key_a}", key_a)
        .replace("{content_a}", content_a)
        .replace("{key_b}", key_b)
        .replace("{content_b}", content_b)
        .replace("{explanation}", explanation)
}
