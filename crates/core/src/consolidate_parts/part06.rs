#[cfg(test)]
mod hold_key_tests {
    use super::{fnv1a_hex, order_independent_pair_key};

    /// spec-02 R4: the hold key is derived from the PAIR, not from the plan's
    /// arbitrary key order. `HashMap` iteration order decides whether a plan
    /// carries (a, b) or (b, a), so the key material must be
    /// order-independent — otherwise a re-run over the same conflict writes a
    /// SECOND hold item instead of overwriting the first, and the documented
    /// idempotency is fiction.
    #[test]
    fn hold_key_is_order_independent() {
        let ab = fnv1a_hex(&order_independent_pair_key("a", "b"));
        let ba = fnv1a_hex(&order_independent_pair_key("b", "a"));
        assert_eq!(
            ab, ba,
            "the pair (a,b) and (b,a) name the same hold item, so the digest              must be identical"
        );
        // The key shape the REST surface exposes: `amem-hold/<16 lowercase
        // hex chars>`.
        assert_eq!(ab.len(), 16, "16-hex digest, got {ab}");
        assert!(
            ab.chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "lowercase hex only, got {ab}"
        );
    }

    /// The NUL separator is load-bearing: without it, `("ab", "c")` and
    /// `("a", "bc")` would hash to the same key (`ab\0c` vs `a\0bc` — no,
    /// WITH the NUL they differ; without it `"abc"` == `"abc"`).
    #[test]
    fn pair_key_material_keeps_distinct_pairs_distinct() {
        assert_ne!(
            order_independent_pair_key("ab", "c"),
            order_independent_pair_key("a", "bc"),
            "the NUL separator must keep (ab, c) and (a, bc) apart"
        );
        // And identical inputs hash identically, obviously.
        assert_eq!(
            order_independent_pair_key("pooling-a", "pooling-b"),
            order_independent_pair_key("pooling-a", "pooling-b")
        );
    }
}

#[cfg(all(test, feature = "llm"))]
mod plan_action_tests {
    use super::*;

    /// The exact-token matcher dropped genuine plans whose answer was prose.
    /// Across 45,562 measured plans, 20 real `merge` answers arrived as
    /// `"merge — …"` and fell into the catch-all uncounted (register C23(a)).
    #[test]
    fn prose_answers_normalize_to_the_action_they_name() {
        assert_eq!(normalize_action("merge"), Some("merge"));
        assert_eq!(normalize_action("  MERGE  "), Some("merge"));
        // The measured production shapes.
        assert_eq!(
            normalize_action("merge — they describe the same work"),
            Some("merge")
        );
        assert_eq!(
            normalize_action("merge: because they overlap"),
            Some("merge")
        );
        assert_eq!(normalize_action("`keep_both`"), Some("keep_both"));
        assert_eq!(normalize_action("archive_a."), Some("archive_a"));
        assert_eq!(
            normalize_action("tag_conflict (both are true)"),
            Some("tag_conflict")
        );
    }

    /// Normalisation must not *invent* an action. A leading token that merely
    /// starts like one is not a match — otherwise the matcher would
    /// manufacture a decision the model never made.
    #[test]
    fn a_token_that_only_starts_like_an_action_does_not_match() {
        assert_eq!(normalize_action("merging the two items"), None);
        assert_eq!(normalize_action("archived"), None);
        assert_eq!(normalize_action("conservative"), None);
        assert_eq!(normalize_action(""), None);
        assert_eq!(normalize_action("   "), None);
    }

    /// Every action the prompt advertises as implemented must be either known
    /// (and therefore classified, applied or explicitly held) or reported as
    /// unrecognized. `mark_conditional` / `update_a` / `update_b` are named in
    /// the prompt but unimplemented: they must land in `unrecognized`, not be
    /// silently swallowed as they were before.
    #[test]
    fn unimplemented_prompt_actions_are_reported_not_swallowed() {
        for a in ["mark_conditional", "update_a", "update_b"] {
            assert_eq!(
                normalize_action(a),
                None,
                "{a} is advertised by the prompt but not implemented, so it must \
                 be reported as unrecognized rather than silently ignored"
            );
        }
    }

    /// The auto-application allowlist is the safety decision, and it must not
    /// drift silently: the destructive one-sided archives stay OUT even though
    /// the model marks them `auto_resolvable: true` (45,462 / 45,562 measured
    /// plans = the field carries no signal).
    #[test]
    fn destructive_actions_are_never_auto_applied() {
        for a in ["archive_a", "archive_b", "deprecate_a", "deprecate_b"] {
            assert!(
                !AUTO_APPLICABLE_ACTIONS.contains(&a),
                "{a} is destructive and must not be auto-applied on the \
                 model's own `auto_resolvable` claim"
            );
        }
        for a in ["keep_both", "tag_conflict", "merge"] {
            assert!(
                AUTO_APPLICABLE_ACTIONS.contains(&a),
                "{a} is non-destructive (merge is recoverable within the \
                 archive grace period) and should be applicable"
            );
        }
        // Nothing may be auto-applicable without being a known action.
        for a in AUTO_APPLICABLE_ACTIONS {
            assert!(
                KNOWN_ACTIONS.contains(a),
                "{a} is auto-applicable but not a known action"
            );
        }
    }
}

#[cfg(test)]
mod infer_type_tests {
    use super::infer_type;

    fn t(key: &str, tags: &[&str]) -> Option<String> {
        infer_type(key, &tags.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn tag_naming_a_type_wins() {
        // #spec is the dominant measured tag among untyped items.
        assert_eq!(
            t("claude-pi-delegation/spec-29", &["spec", "sdd"]),
            Some("spec".into())
        );
        // Plural tag is singularised.
        assert_eq!(t("x/notes", &["rules"]), Some("rule".into()));
    }

    #[test]
    fn key_path_segment_types() {
        // Second segment is the classifier in measured families.
        assert_eq!(
            t("amem/incident/bare-invocation-created-junk-store", &[]),
            Some("incident".into())
        );
        assert_eq!(
            t("workspace/specs/01-idle-time-condensation-v1", &[]),
            Some("spec".into())
        );
        assert_eq!(
            t("hermes/rules/ollama-cloud-per-model-limits", &[]),
            Some("rule".into())
        );
        assert_eq!(t("amem/fix/c32-think-was-nested", &[]), Some("fix".into()));
    }

    #[test]
    fn activity_ledger_keys() {
        assert_eq!(
            t(
                "workspace/activity/20260920/t<turn>/end-of-task",
                &["pidag"],
            ),
            Some("activity".into())
        );
    }

    #[test]
    fn untypeable_keys_stay_untyped() {
        // No type word anywhere in key or tags — must stay None.
        assert_eq!(t("turbovec/rust-vector-index", &["deepseek"]), None);
        // A first segment matching only when the key has depth is handled;
        // single-segment keys never infer.
        assert_eq!(t("just-a-key", &[]), None);
    }

    #[test]
    fn already_type_words_in_first_segment_with_depth() {
        // `ops/...` inside topic amem: first segment names the kind.
        // `ops` must stay `ops` — the retention ladder keys on it, and a blind
        // plural-strip produced `op`, which the ladder does not know, silently
        // dropping every typed amem/ops/... item to the default half-life
        // (opus re-review finding #1).
        assert_eq!(
            t("ops/llamacpp-laguna-pi-couple-live-2026-09-20", &[]),
            Some("ops".into())
        );
        // The real plurals still singularise.
        assert_eq!(t("specs/01-thing", &[]), Some("spec".into()));
        assert_eq!(t("rules/some-rule", &[]), Some("rule".into()));
    }

    // -----------------------------------------------------------------------
    // Register C67 — a failed write must move a counter.
    //
    // These are the tests that separate a control from a decoration. Asserting
    // `write_failures == 0` after a healthy run proves NOTHING: the counter
    // could be unreachable and the assertion would still pass. So each test
    // here ARMS a failure through the store's test-only hook and asserts the
    // failure is counted. Delete the counter and these fail; that is the point.
    // -----------------------------------------------------------------------

    // `HashMap` here is `std::collections::HashMap` via this module's top-level import.
    use crate::consolidate::HashMap;
    // `tag_conflict_pair` is gated behind `llm`; gate the import to match, or the lib TEST target
    // cannot compile under `--features entity-graph` alone (E0432). The tests that use it are
    // already gated the same way, so nothing is cfg'd away.
    #[cfg(feature = "llm")]
    use crate::consolidate::tag_conflict_pair;
    use crate::types::MemoryItem;

    /// Build a `MemoryItem` with throwaway metadata.
    fn item(key: &str, content: &str) -> MemoryItem {
        use crate::types::{MemoryScope, Metadata};
        MemoryItem {
            key: key.to_string(),
            content: content.to_string(),
            metadata: Metadata {
                topic: "test".to_string(),
                related_topics: vec![],
                tags: vec![],
                scope: MemoryScope::Global,
                timestamp: chrono::Utc::now(),
                importance: 0.5,
            },
        }
    }

    /// A `ConflictResolutionPlan` that the apply loop will actually act on.
    fn plan(action: &str, key_a: &str, key_b: &str) -> crate::types::ConflictResolutionPlan {
        crate::types::ConflictResolutionPlan {
            key_a: key_a.to_string(),
            key_b: key_b.to_string(),
            is_real_conflict: true,
            conflict_type: "contextual".to_string(),
            confidence: 0.9,
            explanation: "test".to_string(),
            resolution_options: vec![],
            recommended_action: action.to_string(),
            auto_resolvable: true,
        }
    }

    /// Register C67, the `tag_conflict` arm: when the tag write FAILS, the
    /// failure must land in `write_failures` AND the item must NOT be counted
    /// as tagged — the counter for "carries the tag now" cannot include an
    /// item whose write was lost.
    #[cfg(feature = "llm")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_conflict_tag_write_is_counted_not_swallowed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = crate::store::RedbStore::open(dir.path()).expect("open store");

        let a = item("t/a", "alpha content");
        let b = item("t/b", "beta content");
        tokio::task::block_in_place(|| store.store_item(&a)).expect("seed a");
        tokio::task::block_in_place(|| store.store_item(&b)).expect("seed b");

        let mut items = HashMap::new();
        items.insert(a.key.clone(), a.clone());
        items.insert(b.key.clone(), b.clone());

        let p = plan("tag_conflict", &a.key, &b.key);

        // Sanity: with a healthy store the write succeeds and nothing is lost.
        let (tagged, keys, failures, _stale) = tag_conflict_pair(&store, &p, &items).await;
        assert_eq!(failures, 0, "healthy store must not report failures");
        assert_eq!(tagged, 2, "both items should carry `conflict`");
        assert_eq!(keys.len(), 2, "both new tags need a re-index");

        // Now arm the failure: both writes must fail, and BOTH must be counted.
        store.fail_next_store_item_calls(2);
        let (tagged, keys, failures, _stale) = tag_conflict_pair(&store, &p, &items).await;
        assert_eq!(
            failures, 2,
            "a lost tag write must be counted — before C67 it moved no counter"
        );
        assert_eq!(
            tagged, 0,
            "an item whose write failed does NOT carry the tag, so it must not \
             be counted as tagged"
        );
        assert!(
            keys.is_empty(),
            "a failed write must not schedule a re-index — there is nothing \
             new to index"
        );
    }
}
