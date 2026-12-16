#[cfg(test)]
mod synthesis_reply_tests {
    use super::synthesis_attempt_from_json;
    use crate::synthesis::SynthesisAttempt;
    use serde_json::json;

    /// R13: the four reply shapes named in the spec's TDD table map to the
    /// four distinct outcomes.
    #[test]
    fn the_llm_reply_maps_to_an_attempt() {
        assert!(matches!(
            synthesis_attempt_from_json(&json!({"pattern": false})),
            SynthesisAttempt::Declined
        ));

        match synthesis_attempt_from_json(&json!({
            "pattern": true,
            "synthesis": "the shared generalisation",
            "cites": ["a", "b", "c"],
        })) {
            SynthesisAttempt::Draft(draft) => {
                assert_eq!(draft.content, "the shared generalisation");
                assert_eq!(draft.cites, vec!["a", "b", "c"]);
            }
            other => panic!("expected Draft, got {other:?}"),
        }

        assert!(matches!(
            synthesis_attempt_from_json(&json!({
                "pattern": true,
                "synthesis": "missing cites entirely",
            })),
            SynthesisAttempt::Unparseable
        ));

        assert!(matches!(
            synthesis_attempt_from_json(&json!({
                "pattern": true,
                "synthesis": "cites is not an array",
                "cites": "a,b,c",
            })),
            SynthesisAttempt::Unparseable
        ));
    }
}
