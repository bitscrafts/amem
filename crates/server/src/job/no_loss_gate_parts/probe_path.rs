// spec-40 (DEF-056): which path serves each probed population.

pub fn is_knowledge(key: &str) -> bool {
    !agent_memory_core::telemetry::is_telemetry_key(key)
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

