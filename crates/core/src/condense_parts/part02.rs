// ---------------------------------------------------------------------------
// Pure tests (R2-R5)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::MemoryScope;
    use chrono::Utc;

    fn item(key: &str, tags: &[&str], content: &str) -> MemoryItem {
        MemoryItem {
            key: key.to_string(),
            content: content.to_string(),
            metadata: Metadata {
                topic: "t".to_string(),
                related_topics: vec![],
                tags: tags.iter().map(|t| t.to_string()).collect(),
                scope: MemoryScope::Topic("t".to_string()),
                timestamp: Utc::now(),
                importance: 0.5,
            },
        }
    }

    // -- R2-C: condensation_source / is_condensation ----------------------

    #[test]
    fn a_forged_condensed_tag_is_not_a_condensation() {
        // type:condensed + condensed-from:x, but key is "y" (wrong shape).
        let wrong_key = item("y", &[CONDENSED_TYPE_TAG, "condensed-from:x"], "c");
        assert_eq!(condensation_source(&wrong_key), None);

        // Missing the type tag entirely.
        let missing_type = item("condensed/x", &["condensed-from:x"], "c");
        assert_eq!(condensation_source(&missing_type), None);

        // Two condensed-from: tags — ambiguous.
        let two_from_tags = item(
            "condensed/x",
            &[CONDENSED_TYPE_TAG, "condensed-from:x", "condensed-from:z"],
            "c",
        );
        assert_eq!(condensation_source(&two_from_tags), None);

        // The correct shape.
        let correct = item(
            "condensed/x",
            &[CONDENSED_TYPE_TAG, "condensed-from:x"],
            "c",
        );
        assert_eq!(condensation_source(&correct), Some("x"));
        assert!(is_condensation(&correct));
        assert!(!is_condensation(&wrong_key));
        assert!(!is_condensation(&missing_type));
        assert!(!is_condensation(&two_from_tags));
    }

    // -- R3: build_condensation ---------------------------------------------

    #[test]
    fn a_condensation_carries_the_original_identity() {
        let archived = item("orig/k", &["pinned", "type:rule", "zqxtag"], "hello world");
        let c = build_condensation(&archived);
        assert_eq!(c.key, "condensed/orig/k");
        for t in ["pinned", "type:rule", "zqxtag"] {
            assert!(c.metadata.tags.iter().any(|x| x == t), "missing {t}");
        }
        assert!(c.metadata.tags.iter().any(|t| t == CONDENSED_TYPE_TAG));
        let from_tags: Vec<&String> = c
            .metadata
            .tags
            .iter()
            .filter(|t| t.starts_with(CONDENSED_FROM_TAG_PREFIX))
            .collect();
        assert_eq!(from_tags.len(), 1);
        assert_eq!(from_tags[0], "condensed-from:orig/k");
        assert_eq!(c.metadata.topic, archived.metadata.topic);
        assert_eq!(c.metadata.scope, archived.metadata.scope);
        assert_eq!(c.metadata.timestamp, archived.metadata.timestamp);
        assert_eq!(c.metadata.importance, archived.metadata.importance);
    }

    #[test]
    fn a_long_body_is_cut_on_a_char_boundary() {
        let body: String = std::iter::repeat_n('é', 500).collect();
        let archived = item("orig/long", &[], &body);
        let c = build_condensation(&archived);
        // 400 chars + trailing ellipsis, never a byte-slice panic.
        assert_eq!(c.content.chars().count(), CONDENSED_MAX_CHARS + 1);
        assert!(c.content.ends_with('\u{2026}'));
    }

    #[test]
    fn a_short_body_is_kept_whole() {
        let body = "a".repeat(50);
        let archived = item("orig/short", &[], &body);
        let c = build_condensation(&archived);
        assert_eq!(c.content, body);
    }

    #[test]
    fn an_empty_body_condenses_to_its_key() {
        let archived = item("orig/empty", &[], "   ");
        let c = build_condensation(&archived);
        assert_eq!(c.content, archived.key);
    }

    #[test]
    fn a_stray_condensed_from_tag_is_replaced() {
        let archived = item("orig/k2", &["condensed-from:zzz"], "body text");
        let c = build_condensation(&archived);
        let from_tags: Vec<&String> = c
            .metadata
            .tags
            .iter()
            .filter(|t| t.starts_with(CONDENSED_FROM_TAG_PREFIX))
            .collect();
        assert_eq!(from_tags.len(), 1, "exactly one condensed-from: tag");
        assert_eq!(from_tags[0], "condensed-from:orig/k2");
    }

    // -- R4: classify_candidate ----------------------------------------------

    fn plain_archived() -> MemoryItem {
        item("orig/c", &[], "body")
    }

    fn live_condensation_of(original_key: &str) -> MemoryItem {
        item(
            &condensed_key(original_key),
            &[
                CONDENSED_TYPE_TAG,
                &format!("condensed-from:{original_key}"),
            ],
            "condensed body",
        )
    }

    #[test]
    fn classify_archived_condensation_is_never_evicted() {
        let already_condensation = item(
            "condensed/orig/c",
            &[CONDENSED_TYPE_TAG, "condensed-from:orig/c"],
            "body",
        );
        assert_eq!(
            classify_candidate(&already_condensation, false, None, false),
            CandidateAction::SkipArchivedCondensation
        );
    }

    #[test]
    fn classify_live_key_is_skipped() {
        assert_eq!(
            classify_candidate(&plain_archived(), true, None, false),
            CandidateAction::SkipLiveKey
        );
    }

    #[test]
    fn classify_condensation_archived_is_skipped() {
        assert_eq!(
            classify_candidate(&plain_archived(), false, None, true),
            CandidateAction::SkipCondensationArchived
        );
    }

    #[test]
    fn classify_key_squatted_is_skipped() {
        let squatter = item("condensed/orig/c", &[], "not a condensation");
        assert_eq!(
            classify_candidate(&plain_archived(), false, Some(&squatter), false),
            CandidateAction::SkipKeySquatted
        );
    }

    #[test]
    fn classify_no_condensation_yet_condenses() {
        assert_eq!(
            classify_candidate(&plain_archived(), false, None, false),
            CandidateAction::Condense
        );
    }

    #[test]
    fn classify_condensation_already_live_resumes() {
        let live_c = live_condensation_of("orig/c");
        assert_eq!(
            classify_candidate(&plain_archived(), false, Some(&live_c), false),
            CandidateAction::Condense
        );
    }

    #[test]
    fn classify_precedence() {
        // Archived-condensation AND live-key both true: archived-condensation
        // wins (checked first).
        let already_condensation = item(
            "condensed/orig/c",
            &[CONDENSED_TYPE_TAG, "condensed-from:orig/c"],
            "body",
        );
        assert_eq!(
            classify_candidate(&already_condensation, true, None, false),
            CandidateAction::SkipArchivedCondensation
        );
    }

    // -- R5-C: condensation_proven --------------------------------------------

    #[test]
    fn a_redb_row_without_a_bm25_doc_is_not_proof() {
        let expected = live_condensation_of("orig/c");
        let stored = expected.clone();
        assert!(!condensation_proven(&expected, Some(&stored), false));
    }

    #[test]
    fn a_bm25_doc_without_a_redb_row_is_not_proof() {
        let expected = live_condensation_of("orig/c");
        assert!(!condensation_proven(&expected, None, true));
    }

    #[test]
    fn different_content_is_not_proof() {
        let expected = live_condensation_of("orig/c");
        let mut stored = expected.clone();
        stored.content = "different content entirely".to_string();
        assert!(!condensation_proven(&expected, Some(&stored), true));
    }

    #[test]
    fn both_present_is_proof() {
        let expected = live_condensation_of("orig/c");
        let stored = expected.clone();
        assert!(condensation_proven(&expected, Some(&stored), true));
    }
}
