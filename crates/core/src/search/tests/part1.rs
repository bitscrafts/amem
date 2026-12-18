use super::*;

#[test]
fn test_rrf_single_list() {
    let rankings = vec![vec![
        ("a".to_string(), 1.0),
        ("b".to_string(), 0.5),
        ("c".to_string(), 0.1),
    ]];
    let result = reciprocal_rank_fusion(&rankings, 60.0);
    assert_eq!(result[0].0, "a");
    assert!(result[0].1 > result[1].1);
}

#[test]
fn test_rrf_two_lists_fusion() {
    // "a" ranked 1st in list1, "b" ranked 1st in list2 — both tied.
    let rankings = vec![
        vec![("a".to_string(), 1.0), ("b".to_string(), 0.5)],
        vec![("b".to_string(), 1.0), ("a".to_string(), 0.5)],
    ];
    let result = reciprocal_rank_fusion(&rankings, 60.0);
    // Both have equal rank 1 and 2 from each list — scores should be equal.
    assert!((result[0].1 - result[1].1).abs() < 1e-10);
}

#[test]
fn test_rrf_empty_input() {
    let result = reciprocal_rank_fusion(&[], 60.0);
    assert!(result.is_empty());
}

#[test]
fn test_rrf_item_appearing_in_both_lists_scores_higher() {
    // "shared" appears in both lists; "solo" only in one.
    // "shared" should accumulate more score.
    let rankings = vec![
        vec![("shared".to_string(), 1.0), ("solo".to_string(), 0.5)],
        vec![("shared".to_string(), 1.0)],
    ];
    let result = reciprocal_rank_fusion(&rankings, 60.0);
    let shared_score = result.iter().find(|(k, _)| k == "shared").unwrap().1;
    let solo_score = result.iter().find(|(k, _)| k == "solo").unwrap().1;
    assert!(
        shared_score > solo_score,
        "shared item ({shared_score}) should outscore solo item ({solo_score})"
    );
}

#[test]
fn test_temporal_decay_fresh() {
    // A very fresh timestamp should give a multiplier close to 1.0.
    let ts = Utc::now();
    let m = temporal_decay_multiplier(ts, 29.5);
    assert!(m > 0.99, "fresh item multiplier was {m}, expected > 0.99");
}

#[test]
fn test_temporal_decay_half_life() {
    // An item exactly one half-life old should return ~0.5.
    let half_life_days = 7.0;
    let ts = Utc::now() - chrono::Duration::days(7);
    let m = temporal_decay_multiplier(ts, half_life_days);
    // Allow ±1% tolerance for test execution time.
    assert!(
        (m - 0.5).abs() < 0.01,
        "half-life multiplier was {m}, expected ~0.5"
    );
}

#[test]
fn test_temporal_decay_future_timestamp_clamps_to_one() {
    // A timestamp in the near future (clock skew) must not produce a value > 1.0
    // and must not panic. The age clamped to 0 gives 0.5^0 = 1.0.
    let ts = Utc::now() + chrono::Duration::seconds(10);
    let m = temporal_decay_multiplier(ts, 29.5);
    assert!(
        (m - 1.0).abs() < 1e-9,
        "future-ts multiplier was {m}, expected 1.0"
    );
}

/// R1/R2: the ladder, by `type:` tag.
#[test]
fn half_life_follows_the_type_ladder() {
    assert_eq!(half_life_for(&topic_scoped(&["type:rule"]), 29.5), 365.0);
    assert_eq!(half_life_for(&topic_scoped(&["type:activity"]), 29.5), 14.0);
    assert_eq!(half_life_for(&topic_scoped(&["type:finding"]), 29.5), 90.0);
    assert_eq!(half_life_for(&topic_scoped(&["type:fix"]), 29.5), 45.0);
    assert_eq!(
        half_life_for(&topic_scoped(&["type:synthesis"]), 29.5),
        180.0
    );
}

/// R2: absent or unknown kinds fall back to the default, so untagged items
/// decay exactly as they do today.
#[test]
fn unknown_and_absent_types_keep_the_default() {
    assert_eq!(half_life_for(&topic_scoped(&[]), 29.5), 29.5);
    assert_eq!(half_life_for(&topic_scoped(&["type:banana"]), 29.5), 29.5);
    // A non-type tag must not be mistaken for a kind.
    assert_eq!(half_life_for(&topic_scoped(&["spec", "sdd"]), 29.5), 29.5);
}

/// R3: promotion to Global scope doubles the kind's half-life.
#[test]
fn global_scope_doubles_the_half_life() {
    assert_eq!(half_life_for(&topic_scoped(&["type:finding"]), 29.5), 90.0);
    assert_eq!(
        half_life_for(&item_with(&["type:finding"], MemoryScope::Global), 29.5),
        180.0
    );
}

/// R5: the query-time decay floor — a rule keeps at least 30% of its score
/// forever, so a 400-day-old rule is still ranked above zero.
#[test]
fn query_decay_has_a_floor() {
    let old = Utc::now() - Duration::days(400);
    let mut it = topic_scoped(&["type:rule"]);
    it.metadata.timestamp = old;
    let h = half_life_for(&it, 29.5);
    let floor = query_decay_floor(&it);
    let decay = floor + (1.0 - floor) * temporal_decay_multiplier(it.metadata.timestamp, h);
    assert!(
        decay >= 0.3,
        "a rule's decay must not fall below 0.3; got {decay}"
    );
    assert!(decay > 0.0, "a rule must never decay to nothing");
}

/// opus re-review #4: an UNTAGGED Global item must keep the caller's
/// default. Doubling a *default* would silently re-time every untagged
/// global item from 29.5d to 59d, contradicting the documented invariant.
#[test]
fn an_untagged_global_item_keeps_the_default() {
    assert_eq!(
        half_life_for(&item_with(&[], MemoryScope::Global), 29.5),
        29.5,
        "an untagged item has no kind, so Global must not double the default"
    );
    // A KNOWN kind still gets the Global bonus.
    assert_eq!(
        half_life_for(&item_with(&["type:rule"], MemoryScope::Global), 29.5),
        730.0,
        "a known kind in Global scope doubles"
    );
}

/// opus re-review #2: with several `type:` tags the LONGEST half-life wins.
/// Layer 1/2 merges union and sort tags, and `type:activity` sorts first —
/// taking the first tag would let a rule merged with an activity row
/// inherit 14 days and be archived.
#[test]
fn the_longest_kind_wins_when_several_are_present() {
    // Alphabetical order puts type:activity FIRST.
    let mut tags = vec!["type:activity", "type:rule"];
    tags.sort();
    assert_eq!(
        tags[0], "type:activity",
        "precondition: activity sorts first"
    );
    assert_eq!(
        half_life_for(&topic_scoped(&tags), 29.5),
        365.0,
        "the rule's 365d must win over the activity row's 14d"
    );
    assert_eq!(
        query_decay_floor(&topic_scoped(&tags)),
        0.3,
        "and the rule floor must win too"
    );
    // Unknown kinds are ignored, not treated as the winner.
    assert_eq!(
        half_life_for(&topic_scoped(&["type:banana", "type:note"]), 29.5),
        14.0
    );
}

/// R5: the floor is lower for other kinds — this pair is what proves the
/// tier distinction (a single hardcoded floor would pass the first row).
#[test]
fn query_decay_floor_is_lower_for_other_kinds() {
    let old = Utc::now() - Duration::days(400);
    let mut it = topic_scoped(&["type:activity"]);
    it.metadata.timestamp = old;
    let floor = query_decay_floor(&it);
    assert!(floor >= 0.1, "floor must be at least 0.1; got {floor}");
    assert!(
        floor < 0.3,
        "a non-rule floor must be BELOW the rule floor; got {floor}"
    );
}

/// R13 (the control): with no usage, every ladder kind, in both scopes,
/// at ages 0/30/400 days, decays EXACTLY as it did before this spec.
#[test]
fn an_item_with_no_usage_decays_exactly_as_today() {
    let now = Utc::now();
    let kinds = [
        "type:rule",
        "type:synthesis",
        "type:finding",
        "type:fix",
        "type:activity",
        "type:banana",
    ];
    let scopes = [MemoryScope::Topic("t".to_string()), MemoryScope::Global];
    for kind in kinds {
        for scope in &scopes {
            for age in [0i64, 30, 400] {
                let mut it = item_with(&[kind], scope.clone());
                it.metadata.timestamp = now - Duration::days(age);
                let (touched, h) = decay_inputs(&it, None, 29.5, now);
                assert_eq!(
                    touched, it.metadata.timestamp,
                    "kind={kind} scope={scope:?} age={age}: clock must be bit-identical to the timestamp"
                );
                assert_eq!(
                    h,
                    half_life_for(&it, 29.5),
                    "kind={kind} scope={scope:?} age={age}: half-life must be bit-identical, not folded"
                );
            }
        }
    }
}

/// R13: an absent USAGE row is not treated as "touched now".
#[test]
fn an_absent_usage_row_is_not_a_recent_touch() {
    let now = Utc::now();
    let mut it = topic_scoped(&[]);
    it.metadata.timestamp = now - Duration::days(400);
    assert_eq!(
        last_touched(&it, None),
        it.metadata.timestamp,
        "must be the timestamp, not `now` (catches unwrap_or(now))"
    );
}

/// R13: `Some(&UsageRecord::default())` must behave IDENTICALLY to
/// `None` — catches treating the zero epoch / zero counters as a touch.
#[test]
fn a_zero_usage_record_behaves_exactly_like_no_record() {
    let now = Utc::now();
    let mut it = topic_scoped(&["type:rule"]);
    it.metadata.timestamp = now - Duration::days(400);
    let default_usage = UsageRecord::default();
    assert_eq!(
        decay_inputs(&it, None, 29.5, now),
        decay_inputs(&it, Some(&default_usage), 29.5, now)
    );
    assert_eq!(
        use_half_life_multiplier(None, now),
        use_half_life_multiplier(Some(&default_usage), now)
    );
    assert_eq!(use_half_life_multiplier(Some(&default_usage), now), 1.0);
}

/// R3: the clock is the MORE RECENT of write time and last read.
#[test]
fn the_clock_is_the_most_recent_touch() {
    let now = Utc::now();
    let mut it = topic_scoped(&[]);
    it.metadata.timestamp = now - Duration::days(400);
    let last_read = now - Duration::days(1);
    let u = usage(0, 1, None, Some(last_read.timestamp()));
    let touched = last_touched(&it, Some(&u));
    assert!(
        (touched - last_read).num_seconds().abs() <= 1,
        "expected ~{last_read}, got {touched}"
    );
}

/// R4/G6: `last_surfaced` alone must NEVER move the clock.
#[test]
fn being_surfaced_does_not_reset_the_clock() {
    let now = Utc::now();
    let mut it = topic_scoped(&[]);
    it.metadata.timestamp = now - Duration::days(400);
    let u = usage(1, 0, Some(now.timestamp()), None);
    assert_eq!(
        last_touched(&it, Some(&u)),
        it.metadata.timestamp,
        "surfacing must not move the clock"
    );
}

/// R5: weight is tiered, not a row count — 5 surfacings and 1 read must
/// both land at W == 1.0.
#[test]
fn the_tier_weights_are_what_counts_as_use() {
    assert_eq!(use_weight(&usage(5, 0, None, None)), 1.0);
    assert_eq!(use_weight(&usage(0, 1, None, None)), 1.0);
}

/// R5: surfacing alone, however large, cannot buy more than `1 + ln 2`.
#[test]
fn surfacing_alone_cannot_buy_unbounded_retention() {
    let now = Utc::now();
    let u = usage(10_000, 0, Some(now.timestamp()), None);
    let mult = use_half_life_multiplier(Some(&u), now);
    assert!(
        mult <= 1.0 + 2.0_f64.ln() + 1e-9,
        "surfacing-only multiplier {mult} exceeded 1+ln2"
    );
}

/// R6: use outside the recency window stops extending the half-life,
/// but the CLOCK still reflects the stale read (R3 is clock, R6 is
/// multiplier — two different gates).
#[test]
fn stale_usage_stops_extending_the_half_life() {
    let now = Utc::now();
    let last_read = now - Duration::days(200);
    let u = usage(0, 50, None, Some(last_read.timestamp()));
    assert_eq!(use_half_life_multiplier(Some(&u), now), 1.0);
    let mut it = topic_scoped(&[]);
    it.metadata.timestamp = now - Duration::days(400);
    let touched = last_touched(&it, Some(&u));
    assert!(
        (touched - last_read).num_seconds().abs() <= 1,
        "expected ~{last_read}, got {touched}"
    );
}

/// R6: recent SURFACING (not a read) still opens the recency window.
#[test]
fn recent_surfacing_keeps_the_window_open() {
    let now = Utc::now();
    let u = usage(
        0,
        3,
        Some((now - Duration::days(2)).timestamp()),
        Some((now - Duration::days(120)).timestamp()),
    );
    assert!(use_half_life_multiplier(Some(&u), now) > 1.0);
}

/// R7: the log law — 7 reads inside the window gives `1 + ln(8)`.
#[test]
fn frequent_use_extends_the_half_life_by_the_log_law() {
    let now = Utc::now();
    let u = usage(0, 7, None, Some(now.timestamp()));
    let mult = use_half_life_multiplier(Some(&u), now);
    assert!(
        (mult - (1.0 + 8.0_f64.ln())).abs() < 1e-9,
        "expected 1+ln8, got {mult}"
    );
}

/// R7: the multiplier is capped at 5.0, however large the count.
#[test]
fn the_multiplier_is_capped() {
    let now = Utc::now();
    let u = usage(0, 1_000_000, None, Some(now.timestamp()));
    assert_eq!(use_half_life_multiplier(Some(&u), now), 5.0);
}

/// R8: the ladder value is MULTIPLIED, not replaced — a Global rule
/// (730d) with 7 recent reads becomes `730 * (1+ln8)`; with no usage it
/// is exactly 730.
#[test]
fn the_kind_ladder_is_multiplied_not_replaced() {
    let now = Utc::now();
    let it = item_with(&["type:rule"], MemoryScope::Global);
    let u = usage(0, 7, None, Some(now.timestamp()));
    let h = effective_half_life(&it, Some(&u), 29.5, now);
    assert!((h - 730.0 * (1.0 + 8.0_f64.ln())).abs() < 1e-6);
    assert_eq!(effective_half_life(&it, None, 29.5, now), 730.0);
}

/// R8: an unknown kind still starts from the CALLER's default, then the
/// use multiplier applies on top of that default (not on the ladder).
#[test]
fn an_unknown_kind_still_starts_from_the_caller_default() {
    let now = Utc::now();
    let it = topic_scoped(&["type:banana"]);
    let u = usage(0, 7, None, Some(now.timestamp()));
    let h = effective_half_life(&it, Some(&u), 29.5, now);
    assert!((h - 29.5 * (1.0 + 8.0_f64.ln())).abs() < 1e-6);
}

#[test]
fn query_term_evidence_is_the_fraction_of_distinct_terms_literally_present() {
    let mut it = topic_scoped(&["stateless", "runbook"]);
    it.key = "agent-memory/runbook/rest-api-queries".to_string();
    it.content = "the rest api keeps no session state".to_string();
    assert_eq!(
        query_term_evidence("rest-api-queries stateless", &it),
        1.0,
        "both identity terms are in the item's key/tags"
    );
    assert!((query_term_evidence("rest-api-queries calibration", &it) - 0.5).abs() < 1e-9);
    assert_eq!(query_term_evidence("unrelated words here", &it), 0.0);
    assert_eq!(
        query_term_evidence("session state", &it),
        0.0,
        "content-only matches are not identity evidence"
    );
    assert_eq!(query_term_evidence("   ", &it), 0.0);
}
