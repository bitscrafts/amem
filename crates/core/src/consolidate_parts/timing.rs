
// spec-39: step timing, total time, and cooperative cancellation for the consolidation pass.

use std::sync::atomic::{AtomicBool, Ordering};

static CONSOLIDATE_CANCEL: AtomicBool = AtomicBool::new(false);

/// Name of the step the pass last entered (for the dropped-client log).
static CURRENT_STEP: std::sync::Mutex<Option<&'static str>> = std::sync::Mutex::new(None);

/// spec-39 R3: the step the pass last entered (or "start" before any step).
pub fn current_consolidate_step() -> String {
    CURRENT_STEP
        .lock()
        .ok()
        .and_then(|g| *g)
        .unwrap_or("start")
        .to_string()
}

/// spec-39 R3: ask a running pass to stop at the next step boundary (client dropped / shutdown).
pub fn cancel_consolidate_pass() {
    CONSOLIDATE_CANCEL.store(true, Ordering::Relaxed);
}

/// Clear any stale cancellation at the start of a new pass.
pub fn reset_consolidate_cancel() {
    CONSOLIDATE_CANCEL.store(false, Ordering::Relaxed);
}

/// spec-39 R3: true when a cancellation was requested; the pass resets the flag when it stops.
pub fn consolidate_cancel_requested() -> bool {
    CONSOLIDATE_CANCEL.load(Ordering::Relaxed)
}

/// Record one step's elapsed seconds in the report and log it as `consolidate: step=<step>
/// elapsed_s=<f>`; returns true when the pass should stop (cancellation requested).
fn record_step(report: &mut ConsolidationReport, step: &str, started: std::time::Instant) -> bool {
    let step_name: &'static str = match step {
        "lint" => "lint",
        "lexical" => "lexical",
        "cosine" => "cosine",
        "conflict" => "conflict",
        "validate" => "validate",
        "synthesis" => "synthesis",
        "decay" => "decay",
        "evict" => "evict",
        _ => "other",
    };
    if let Ok(mut g) = CURRENT_STEP.lock() {
        *g = Some(step_name);
    }
    let secs = started.elapsed().as_secs_f64();
    report.step_elapsed_s.insert(step.to_string(), secs);
    tracing::info!("consolidate: step={step} elapsed_s={secs:.3}");
    if consolidate_cancel_requested() {
        report.cancelled = true;
        tracing::info!("consolidate: cancelled before step after {step} total_elapsed_s={:.3}", report.total_elapsed_s);
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_flag_round_trips_and_resets() {
        reset_consolidate_cancel();
        assert!(!consolidate_cancel_requested());
        cancel_consolidate_pass();
        assert!(consolidate_cancel_requested());
        reset_consolidate_cancel();
        assert!(!consolidate_cancel_requested());
        assert!(!current_consolidate_step().is_empty());
    }

    #[test]
    fn hold_prefix_matches_the_consolidation_hold_topic() {
        // spec-46: ONE inbox prefix — telemetry::HOLD_KEY_PREFIX vs HOLD_TOPIC in this module.
        assert_eq!(
            crate::telemetry::HOLD_KEY_PREFIX,
            format!("{HOLD_TOPIC}/"),
            "the hold prefix and HOLD_TOPIC must not drift"
        );
    }
}
