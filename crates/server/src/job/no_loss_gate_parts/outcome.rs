/// One-line summary written to `no-loss-gate-summary.log` (and the same fields in the log line).
/// Both rates are always present: the gate fails when EITHER exceeds the threshold, so a summary
/// that names only one made a knowledge-only failure read like a global one (DEF-051).
pub struct OutcomeSummary<'a> {
    pub kind: &'a str,
    pub rate: f64,
    pub k_rate: f64,
    pub threshold: f64,
    pub total: usize,
    pub unreachable: usize,
    pub k_total: usize,
    pub k_unreachable: usize,
}

pub fn outcome_summary(o: &OutcomeSummary<'_>) -> String {
    let OutcomeSummary {
        kind,
        rate,
        k_rate,
        threshold,
        total,
        unreachable,
        k_total,
        k_unreachable,
    } = o;
    format!(
        "{kind} rate={rate:.6} knowledge_rate={k_rate:.6} threshold={threshold} total={total} unreachable={unreachable} knowledge_total={k_total} knowledge_unreachable={k_unreachable}"
    )
}

/// Headline for the failure message: names the rate that actually crossed the threshold.
pub fn failure_headline(rate: f64, k_rate: f64, threshold: f64) -> String {
    if is_regression(k_rate, threshold) {
        format!(
            "!! NO-LOSS GATE FAILED: knowledge_rate={k_rate:.6} exceeds threshold={threshold} (unreachable_rate={rate:.6}) !!"
        )
    } else {
        format!(
            "!! NO-LOSS GATE FAILED: unreachable_rate={rate:.6} exceeds threshold={threshold} (knowledge_rate={k_rate:.6}) !!"
        )
    }
}

