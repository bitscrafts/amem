// ---------------------------------------------------------------------------
// R12 — the merge guard
// ---------------------------------------------------------------------------

/// `true` when `a` and `b` are a synthesis/source pair — either carries a
/// `cites:<other.key>` tag naming the other. Used to skip a pair at every
/// merge site (Layer 1, Layer 2, and the LLM `"merge"` plan arm) so the
/// Jaccard/cosine/LLM merge lanes can never absorb a synthesis into (or
/// archive) one of its own sources, silently unioning away its citations.
pub fn is_citation_pair(a: &MemoryItem, b: &MemoryItem) -> bool {
    let a_cites_b = format!("{CITES_TAG_PREFIX}{}", b.key);
    let b_cites_a = format!("{CITES_TAG_PREFIX}{}", a.key);
    a.metadata.tags.iter().any(|t| t == &a_cites_b)
        || b.metadata.tags.iter().any(|t| t == &b_cites_a)
}

// ---------------------------------------------------------------------------
// Pure tests (R1-R7)
// ---------------------------------------------------------------------------
