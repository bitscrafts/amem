use chrono::{DateTime, Utc};
use std::collections::HashMap;

/// Fuse multiple ranked result lists (`(key, score)` pairs, each list
/// independently sorted by descending relevance — the `f64` scores
/// themselves are ignored, only rank order matters for RRF) into a single
/// ranked list of `(key, fused_score)` pairs sorted by descending
/// `fused_score`.
///
/// `k` is the RRF damping constant (typically `60.0`). See the module doc
/// comment's "Reciprocal Rank Fusion" section for the formula.
pub fn reciprocal_rank_fusion(rankings: &[Vec<(String, f64)>], k: f64) -> Vec<(String, f64)> {
    let mut scores: HashMap<String, f64> = HashMap::new();

    for ranking in rankings {
        for (rank, (key, _score)) in ranking.iter().enumerate() {
            // rank is 0-indexed from the iterator; RRF uses 1-indexed rank.
            let contribution = 1.0 / (k + (rank + 1) as f64);
            *scores.entry(key.clone()).or_insert(0.0) += contribution;
        }
    }

    let mut result: Vec<(String, f64)> = scores.into_iter().collect();
    // Sort by descending fused score, tie-broken by ascending key. The key
    // tie-break makes the ordering a deterministic total order — without
    // it, exactly-tied scores would inherit `HashMap`'s per-process random
    // iteration order, so the same corpus could rank differently across
    // process restarts (violating the persistence acceptance invariant:
    // identical top-k before and after a restart).
    result.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    result
}

/// Exponential temporal decay multiplier for an item last touched at
/// `timestamp`, with a given `half_life_days`. Returns `1.0` for an item
/// with `timestamp == now`, decaying toward `0.0` as age grows, halving
/// every `half_life_days`.
///
/// See the module doc comment's "Temporal decay" section for the formula.
/// Intended to be multiplied into a fused RRF score (from
/// [`reciprocal_rank_fusion`]) before final result ordering in
/// `AgentMemory::retrieve_semantic`/`retrieve_related`.
pub fn temporal_decay_multiplier(timestamp: DateTime<Utc>, half_life_days: f64) -> f64 {
    let age_secs = (Utc::now() - timestamp).num_seconds();
    // Clamp to >= 0.0 to handle minor clock skew where timestamp is slightly in the future.
    let age_days = (age_secs as f64 / 86400.0).max(0.0);
    0.5_f64.powf(age_days / half_life_days)
}

/// spec-03 part 2: the decay half-life in days for this item's kind.
///
/// Maps the item's `type:` tag to a ladder value. `MemoryScope::Global` items
/// get their value doubled: promotion to global scope was a deliberate act and
/// should buy longevity.
///
/// **Default is exact ONLY for topic-scoped untagged items.** An untagged item
/// has no kind, so there is no meaningful kind multiplier; previously its
/// half-life was the caller's default (29.5 d) regardless of scope. Doubling a
/// *default* would silently re-time every untagged global item to 59 d, which
/// contradicts "untagged items decay exactly as before" (opus re-review
/// finding #4). The Global bonus therefore requires a KNOWN kind.
///
/// When an item carries several `type:` tags it takes the **longest**
/// half-life. Layer 1/2 merges union and sort tags, so a merged item can carry
/// two kinds, and `type:activity` sorts before everything else — taking the
/// first would let a rule merged with an activity row inherit 14 days and be
/// archived (opus re-review finding #2). Longest wins: a merged item is the
/// union of its parts' value, and over-retaining is the safe direction.
pub fn half_life_for(item: &crate::types::MemoryItem, default_half_life: f64) -> f64 {
    const PREFIX: &str = crate::types::TYPE_TAG_PREFIX;
    let mut h: Option<f64> = None;
    for tag in item.metadata.tags.iter().filter(|t| t.starts_with(PREFIX)) {
        let v = match &tag[PREFIX.len()..] {
            "rule" | "decision" | "architecture" | "spec" | "strategy" => 365.0,
            "synthesis" | "summary" => 180.0,
            "finding" | "insight" | "research" | "review" | "paper" | "doc" | "experiment" => 90.0,
            "fix" | "incident" | "task" | "validation" | "benchmark" | "ops" | "op" => 45.0,
            "activity" | "note" => 14.0,
            _ => continue,
        };
        h = Some(match h {
            Some(prev) => prev.max(v),
            None => v,
        });
    }
    match h {
        Some(kind_half_life) => {
            if matches!(item.metadata.scope, crate::types::MemoryScope::Global) {
                kind_half_life * 2.0
            } else {
                kind_half_life
            }
        }
        // No recognised kind: the caller's default, unchanged by scope.
        None => default_half_life,
    }
}

/// spec-03 part 2: the query-time decay floor for this item's kind.
///
/// The same multiplier that archives also multiplied the query-time score, so
/// a 180-day-old item ranked at ×0.0146 — unretrievable long before it was
/// archived. The floor keeps recency meaningful without erasing: durable kinds
/// (rules, decisions, architecture, specs, strategy) keep at least 30% of their
/// score forever, everything else at least 10%.
///
/// When an item carries several kinds the **longest-lived** wins, matching
/// `half_life_for` (opus re-review finding #2) — a rule merged with an
/// activity row must not be demoted to the 10% floor.
pub fn query_decay_floor(item: &crate::types::MemoryItem) -> f64 {
    const PREFIX: &str = crate::types::TYPE_TAG_PREFIX;
    let is_rule = item.metadata.tags.iter().any(|t| {
        t.starts_with(PREFIX)
            && matches!(
                &t[PREFIX.len()..],
                "rule" | "decision" | "architecture" | "spec" | "strategy"
            )
    });
    if is_rule { 0.3 } else { 0.1 }
}

/// DEF-066 part 3: strength of the query's exact-term evidence for an item's IDENTITY, in `[0, 1]`.
///
/// Identity = the item's key and tags (never its content): the no-loss probe and the hook build
/// queries from those identity terms, so recency decay must be a prior — not an eraser — when a
/// query's distinct terms literally appear in the item's own name/tags. Content-only matches keep
/// their plain decay, which preserves the usage-retention ordering of old items (spec-06).
/// Returns the fraction of distinct query terms found (empty query -> 0.0).
pub fn query_term_evidence(query: &str, item: &crate::types::MemoryItem) -> f64 {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| c == '"' || c == '\'').to_lowercase())
        .filter(|w| !w.is_empty())
        .collect();
    if terms.is_empty() {
        return 0.0;
    }
    let mut hay = String::new();
    hay.push_str(&item.key.to_lowercase());
    hay.push(' ');
    for t in &item.metadata.tags {
        hay.push_str(&t.to_lowercase());
        hay.push(' ');
    }
    let hit = terms
        .iter()
        .filter(|t| term_at_boundary(&hay, t))
        .count();
    hit as f64 / terms.len() as f64
}

/// True when `term` occurs in `hay` with non-alphanumeric (or string edge) on both sides, so
/// `state` does not match inside `stateless` while `rest-api-queries` still matches a segment.
fn term_at_boundary(hay: &str, term: &str) -> bool {
    let mut from = 0;
    while let Some(pos) = hay[from..].find(term) {
        let start = from + pos;
        let end = start + term.len();
        let before_ok = start == 0
            || !hay[..start]
                .chars()
                .next_back()
                .map(|c| c.is_alphanumeric())
                .unwrap_or(false);
        let after_ok = end == hay.len()
            || !hay[end..]
                .chars()
                .next()
                .map(|c| c.is_alphanumeric())
                .unwrap_or(false);
        if before_ok && after_ok {
            return true;
        }
        from = start + term.len().max(1);
    }
    false
}

/// spec-06 R5: weight of one `surfaced` increment toward the use score —
/// hard-capped (see [`SURFACED_WEIGHT_CAP`]) because surfacing is the ranker
/// grading its own homework: an item ranked highly gets surfaced more, which
/// would otherwise compound into an attractor loop.
pub const USE_WEIGHT_SURFACED: f64 = 0.2;

/// spec-06 R5: weight of one `read` increment toward the use score. A direct
/// read is a much stronger use signal than being shown in results, so it is
/// weighted 5x `USE_WEIGHT_SURFACED` and never capped. (A third tier,
/// `acted`, weighted higher still at 3.0, is deferred to a future spec —
/// see spec-06 §"Deliberately not in this part"; `UsageRecord` has no field
/// for it today.)
pub const USE_WEIGHT_READ: f64 = 1.0;

/// spec-06 R5: the `surfaced` contribution to the use score saturates here,
/// regardless of how large `surfaced` grows — so surfacing alone can never
/// buy more than `1 + ln(2)` of half-life multiplier (see
/// [`USE_MULTIPLIER_MAX`]).
pub const SURFACED_WEIGHT_CAP: f64 = 1.0;

/// spec-06 R6: use only counts toward the half-life multiplier if the most
/// recent touch (read or surfacing) falls within this many days of `now`.
/// Approximates a windowed "reads in the last 90 days" signal from the
/// cumulative counters actually stored (`day_bucket`/`day_increments` are an
/// anti-gaming cap, not history) — it can under-credit recently-stopped use,
/// but can never over-credit it.
pub const RECENT_USE_WINDOW_DAYS: f64 = 90.0;

/// spec-06 R7: ceiling on the half-life multiplier. At the ladder's most
/// durable kind (Global rule, 730 d) this bounds the worst case to
/// 730 × 5 = 3650 d of half-life.
pub const USE_MULTIPLIER_MAX: f64 = 5.0;

/// spec-06 R5: tiered use weight — `surfaced` capped, `read` uncapped. A
/// private helper (not part of the four-function public seam) so R5's unit
/// tests can assert the weight formula directly.
fn use_weight(usage: &crate::types::UsageRecord) -> f64 {
    (USE_WEIGHT_SURFACED * usage.surfaced as f64).min(SURFACED_WEIGHT_CAP)
        + USE_WEIGHT_READ * usage.read as f64
}

/// spec-06 R3: the decay clock for an item — the most recent time it was
/// either written or read. `last_surfaced` never moves the clock (R4, G6):
/// surfacing is the ranker grading its own homework, and letting it feed
/// back into the very decay that drives ranking would be an attractor loop.
///
/// `None` usage, or a usage record whose `last_read` is `None`, returns
/// `item.metadata.timestamp` bit-identical — this is the R13 control: with
/// no usage, every item decays exactly as it did before this spec.
pub fn last_touched(
    item: &crate::types::MemoryItem,
    usage: Option<&crate::types::UsageRecord>,
) -> DateTime<Utc> {
    match usage
        .and_then(|u| u.last_read)
        .and_then(|secs| DateTime::from_timestamp(secs, 0))
    {
        Some(last_read) => item.metadata.timestamp.max(last_read),
        None => item.metadata.timestamp,
    }
}

/// spec-06 R6/R7: the half-life multiplier from use. `1.0` (exact) with no
/// usage, or when the most recent touch (read or surfacing — surfacing is
/// read here only as a recency gate, per R4/R6, never as the clock itself)
/// is older than [`RECENT_USE_WINDOW_DAYS`]. Otherwise
/// `clamp(1 + ln(1 + W), 1.0, USE_MULTIPLIER_MAX)` where `W` is
/// [`use_weight`] — this is the R13 control other half: `ln(1) == 0`, so an
/// all-zero record collapses to exactly `1.0` too, not merely close to it.
pub fn use_half_life_multiplier(
    usage: Option<&crate::types::UsageRecord>,
    now: DateTime<Utc>,
) -> f64 {
    let Some(u) = usage else {
        return 1.0;
    };
    let most_recent_touch = [u.last_read, u.last_surfaced]
        .into_iter()
        .flatten()
        .filter_map(|secs| DateTime::from_timestamp(secs, 0))
        .max();
    let recent = match most_recent_touch {
        Some(t) => (now - t).num_seconds() as f64 / 86400.0 <= RECENT_USE_WINDOW_DAYS,
        None => false,
    };
    if !recent {
        return 1.0;
    }
    (1.0 + use_weight(u).ln_1p()).clamp(1.0, USE_MULTIPLIER_MAX)
}

/// spec-06 R8: the kind-ladder half-life ([`half_life_for`]), multiplied —
/// never replaced — by the use multiplier, including on the unknown-kind
/// default branch. Ladder values/rules are untouched (G5); this only scales
/// the result.
pub fn effective_half_life(
    item: &crate::types::MemoryItem,
    usage: Option<&crate::types::UsageRecord>,
    default_half_life: f64,
    now: DateTime<Utc>,
) -> f64 {
    half_life_for(item, default_half_life) * use_half_life_multiplier(usage, now)
}

/// spec-06 R2: the ONLY way either decay site (ranking in
/// `AgentMemory::retrieve_semantic`, archival in `consolidate::consolidate`
/// Step 3) obtains its `(timestamp, half_life)` inputs. A shared seam on the
/// *inputs* rather than the final multiplier, because ranking applies
/// `query_decay_floor` and archival does not — a shared final-multiplier
/// helper would need a flag, and flags drift.
pub fn decay_inputs(
    item: &crate::types::MemoryItem,
    usage: Option<&crate::types::UsageRecord>,
    default_half_life: f64,
    now: DateTime<Utc>,
) -> (DateTime<Utc>, f64) {
    (
        last_touched(item, usage),
        effective_half_life(item, usage, default_half_life, now),
    )
}
