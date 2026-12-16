use super::*;

/// R13 (the archival control) — D2: a 6-item corpus of mixed ages/kinds,
/// USAGE empty, `ConsolidateOptions::default()` (half_life_days=29.5,
/// decay_floor=0.05). The archived key set must equal the LITERAL expected
/// set, and `memories_archived` must equal the LITERAL expected count.
///
/// This is the one a pure `decay_inputs` unit test structurally cannot
/// catch: a unit test only sees what the function RETURNS, never what the
/// caller (`consolidate.rs` Step 3) actually PASSES to it. Falsification 1
/// (doubling `opts.half_life_days` at the archival call site) can only be
/// caught by a test that drives the real archival call site end to end,
/// which is this one.
///
/// Content is deliberately drawn from six unrelated domains (no shared
/// vocabulary) so consolidate's Layer 1 lexical-duplicate merge cannot
/// fold any pair together and confound the archival comparison.
///
/// Expected outcome, by hand:
/// - fresh-rule       (type:rule, Topic,  age=0d,   imp=0.5): half_life=365,  decay=1.0,     decayed=0.5     -> LIVE
/// - old-rule         (type:rule, Topic,  age=800d, imp=0.5): half_life=365,  decay=0.2188,  decayed=0.1094  -> LIVE
/// - ancient-activity (type:activity, Topic, age=100d, imp=0.5): half_life=14, decay=0.00708, decayed=0.00354 -> ARCHIVED
/// - fresh-activity   (type:activity, Topic, age=1d,   imp=0.5): half_life=14, decay=0.9517,  decayed=0.4758  -> LIVE
/// - untagged-old     (untagged, Topic, age=110d, imp=0.3): half_life=29.5, decay=0.0753, decayed=0.0226 -> ARCHIVED
/// - global-finding   (type:finding, Global, age=250d, imp=0.4): half_life=180, decay=0.3819, decayed=0.1528 -> LIVE
///
/// `half_life_for` only consults `opts.half_life_days` (the `default_half_life`
/// parameter) for a TAGGED item's fallback branch — every `type:*` item here
/// (rule/activity/finding) gets its half-life from the fixed ladder, entirely
/// independent of `opts.half_life_days`. So falsification mutation 1
/// (`opts.half_life_days * 2.0` at the archival call site) can only ever
/// affect `untagged-old`, the one item with NO `type:` tag: 110d is chosen so
/// normal (29.5d half-life) archives it (0.0226 < 0.05) but doubled (59d)
/// rescues it (decay 0.2746, decayed_importance 0.0824 > 0.05) — that flip is
/// what makes the archived SET actually change under the mutation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consolidation_archives_the_same_keys_when_usage_is_empty() {
    let memory = make_memory("spec06-r13-archival-control").await;
    let now = Utc::now();

    struct Fixture {
        key: &'static str,
        content: &'static str,
        tags: &'static [&'static str],
        scope: MemoryScope,
        age_days: i64,
        importance: f32,
    }

    let fixtures: Vec<Fixture> = vec![
        Fixture {
            key: "fresh-rule",
            content: "always validate input before processing user requests",
            tags: &["type:rule"],
            scope: MemoryScope::Topic("t".to_string()),
            age_days: 0,
            importance: 0.5,
        },
        Fixture {
            key: "old-rule",
            content: "database migrations must run inside a single transaction",
            tags: &["type:rule"],
            scope: MemoryScope::Topic("t".to_string()),
            age_days: 800,
            importance: 0.5,
        },
        Fixture {
            key: "ancient-activity",
            content: "renamed variable foo to bar in the parser module",
            tags: &["type:activity"],
            scope: MemoryScope::Topic("t".to_string()),
            age_days: 100,
            importance: 0.5,
        },
        Fixture {
            key: "fresh-activity",
            content: "fixed a typo in the changelog entry for release two",
            tags: &["type:activity"],
            scope: MemoryScope::Topic("t".to_string()),
            age_days: 1,
            importance: 0.5,
        },
        Fixture {
            key: "untagged-old",
            content: "the weather today is unusually cold and windy",
            tags: &[],
            scope: MemoryScope::Topic("t".to_string()),
            age_days: 110,
            importance: 0.3,
        },
        Fixture {
            key: "global-finding",
            content: "quantum entanglement enables correlated measurement outcomes",
            tags: &["type:finding"],
            scope: MemoryScope::Global,
            age_days: 250,
            importance: 0.4,
        },
    ];

    for f in &fixtures {
        memory
            .store_insight(
                f.key,
                f.content,
                Metadata {
                    topic: "t".to_string(),
                    related_topics: vec![],
                    tags: f.tags.iter().map(|t| t.to_string()).collect(),
                    scope: f.scope.clone(),
                    timestamp: now - Duration::days(f.age_days),
                    importance: f.importance,
                },
            )
            .await
            .unwrap();
    }

    // The decay-archive cap (F03f, default 0.02 = 1 item on a 6-item store) has its own test
    // (`integration_consolidate::test_decay_archive_is_capped_per_run`); this test is about the
    // archived SET being independent of usage, so it sweeps uncapped explicitly.
    let report = memory
        .consolidate(ConsolidateOptions {
            max_decay_archive_fraction: 0.0,
            ..Default::default()
        })
        .await
        .unwrap();

    let mut archived: Vec<&str> = Vec::new();
    for f in &fixtures {
        if memory.get_item(f.key).await.unwrap().is_none() {
            archived.push(f.key);
        }
    }
    archived.sort();

    let mut expected = vec!["ancient-activity", "untagged-old"];
    expected.sort();

    assert_eq!(
        archived, expected,
        "the archived key set must equal the literal expected set exactly"
    );
    assert_eq!(
        report.memories_archived, 2,
        "memories_archived must equal the literal expected count exactly; report={report:?}"
    );
}

/// D5: a thin integration-level copy of `search.rs`'s
/// `an_item_with_no_usage_decays_exactly_as_today` (the R13 control), so
/// the spec's own exit criterion —
/// `cargo test --quiet -p agent-memory-core --test integration_usage_retention
///  an_item_with_no_usage_decays_exactly_as_today` — has something to find.
/// The full sweep (every ladder kind x both scopes x three ages) lives in
/// `search.rs`'s `mod tests` and is covered by the OTHER exit criterion
/// (`--lib search::`); this copy exercises the identical assertion once,
/// through the crate's PUBLIC API only, to prove the same guarantee holds
/// from outside the crate too — not a full re-sweep.
#[test]
fn an_item_with_no_usage_decays_exactly_as_today() {
    use agent_memory_core::search::{decay_inputs, half_life_for};

    let now = Utc::now();
    let mut it = MemoryItem {
        key: "k".to_string(),
        content: "c".to_string(),
        metadata: Metadata {
            topic: "t".to_string(),
            related_topics: vec![],
            tags: vec!["type:rule".to_string()],
            scope: MemoryScope::Topic("t".to_string()),
            timestamp: now,
            importance: 0.5,
        },
    };
    for age in [0i64, 30, 400] {
        it.metadata.timestamp = now - Duration::days(age);
        let (touched, h) = decay_inputs(&it, None, 29.5, now);
        assert_eq!(
            touched, it.metadata.timestamp,
            "age={age}: clock must be bit-identical to the timestamp with no usage"
        );
        assert_eq!(
            h,
            half_life_for(&it, 29.5),
            "age={age}: half-life must be bit-identical, not folded, with no usage"
        );
    }
}
