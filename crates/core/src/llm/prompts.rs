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

// ---------------------------------------------------------------------------
// spec-07 (register C39 stage 6): synthesis prompts (R13)
// ---------------------------------------------------------------------------

/// System prompt for [`super::validator::MergeSynthesiser::synthesise_cluster`].
///
/// Instructs the model to look for a single generalisation ("pattern") that
/// none of the cited items states alone, cite only the keys it was shown,
/// invent no fact, and decline explicitly when there is no such pattern —
/// code (`crate::synthesis::validate_draft`) never trusts the citations or
/// content this produces; it only decides whether to keep asking.
pub const SYNTHESIS_SYSTEM: &str = "\
You are a memory synthesis analyst. Given several related memory items, decide whether \
they jointly support ONE generalisation that none of them states alone. Cite only the \
item keys listed below — never invent a key. Add no fact that is absent from the items. \
If there is no such generalisation, decline. Output valid JSON only, no prose.";

/// Render the user prompt for one cluster: every member as `key` + content
/// truncated to [`crate::synthesis::MAX_MEMBER_CHARS`] chars (char-boundary
/// safe — UTF-8 content is never byte-sliced), followed by the reply schema.
pub fn render_synthesis_prompt(cluster: &crate::synthesis::Cluster) -> String {
    let mut body = String::new();
    for member in &cluster.members {
        let truncated = truncate_chars(&member.content, crate::synthesis::MAX_MEMBER_CHARS);
        body.push_str(&format!("Item (key: {}):\n{}\n\n", member.key, truncated));
    }
    body.push_str(
        "Output JSON: {\"pattern\": bool, \"synthesis\": \"<the one generalisation>\", \
         \"cites\": [\"<item key>\", ...]}. If there is no shared pattern, output exactly \
         {\"pattern\": false}.",
    );
    body
}

/// Truncate `s` to at most `max_chars` chars, never splitting a multi-byte
/// UTF-8 character.
fn truncate_chars(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => &s[..byte_idx],
        None => s,
    }
}
