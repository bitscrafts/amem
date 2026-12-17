//! Telemetry key classification and the operator's telemetry switch.
//!
//! Always compiled (no feature gate): `store_insight` consults it on every write, and the health
//! route reports it. Telemetry rows are `workspace/activity/...` items written by the Hermes hooks
//! (ledger, gate, task-start) — useful, and optional (operator, 2026-12-16).

/// Prefix of a telemetry item key (DEF-004).
pub const TELEMETRY_KEY_PREFIX: &str = "workspace/activity/";

/// True when the item key names a telemetry row.
pub fn is_telemetry_key(key: &str) -> bool {
    key.starts_with(TELEMETRY_KEY_PREFIX)
}

/// The telemetry switch: `AGENT_MEMORY_TELEMETRY=0|false|off|no` makes the server accept telemetry
/// rows with 200 but NOT store them (no embed, no index, no graph). Default: enabled.
pub const TELEMETRY_ENV: &str = "AGENT_MEMORY_TELEMETRY";

/// File-config override (`amem.json` `features.telemetry`): -1 unset, 0 off, 1 on.
static OVERRIDE: std::sync::atomic::AtomicI8 = std::sync::atomic::AtomicI8::new(-1);

/// Set the configuration-file switch (the server calls this at startup when the environment
/// variable is absent; the environment variable keeps precedence).
pub fn set_enabled_override(v: Option<bool>) {
    use std::sync::atomic::Ordering;
    OVERRIDE.store(
        match v {
            Some(true) => 1,
            Some(false) => 0,
            None => -1,
        },
        Ordering::Relaxed,
    );
}

/// True unless `AGENT_MEMORY_TELEMETRY` is set to `0`, `false`, `off` or `no` (or the config-file
/// override is off and the environment variable is absent).
pub fn telemetry_enabled() -> bool {
    if let Ok(v) = std::env::var(TELEMETRY_ENV) {
        return !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        );
    }
    OVERRIDE.load(std::sync::atomic::Ordering::Relaxed) != 0
}
