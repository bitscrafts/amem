// spec-40 (DEF-056): which path serves each probed population.

pub fn is_knowledge(key: &str) -> bool {
    // DEF-066: the withheld-conflict inbox (`amem-hold/*`) is not knowledge — no vector, no
    // fulltext doc, no graph node (spec-02 R5) — so it is not a probe of the knowledge population.
    agent_memory_core::telemetry::is_knowledge_key(key)
}

/// DEF-066: the probe population is every live RETRIEVABLE item — telemetry rows (probed through
/// the include_telemetry path) and knowledge rows. The review inbox is excluded from the probe
/// entirely: it can never be retrieved by design, so probing it measures nothing.
pub fn is_probe_population_key(key: &str) -> bool {
    !agent_memory_core::telemetry::is_hold_key(key)
}

/// spec-40: each population is probed through the path that serves it. Knowledge items are
/// reachable on the default path (telemetry excluded); telemetry rows only via the explicit
/// `include_telemetry=true` switch. One home for that decision.
pub fn include_telemetry_for_probe(key: &str) -> bool {
    agent_memory_core::telemetry::is_telemetry_key(key)
}

/// Cache key for a probe query: the answer depends on the path (the telemetry switch), so the same
/// query asked by a knowledge item and by a telemetry item must not share a cache slot.
pub fn probe_cache_key(query: &str, key: &str) -> (String, bool) {
    (query.to_string(), include_telemetry_for_probe(key))
}

/// DEF-066: keep the probe population to live retrievable rows — the review inbox (`amem-hold/*`)
/// has no vector/fulltext/graph node by design, so it is dropped before probing. Returns the kept
/// items and how many inbox rows were excluded.
pub fn probe_population(
    items: Vec<agent_memory_core::types::MemoryItem>,
) -> (Vec<agent_memory_core::types::MemoryItem>, usize) {
    let before = items.len();
    let kept: Vec<_> = items
        .into_iter()
        .filter(|i| is_probe_population_key(&i.key))
        .collect();
    let excluded = before - kept.len();
    (kept, excluded)
}
