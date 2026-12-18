#![cfg(feature = "entity-graph")]
//! DEF-051: the coverage split counts only LIVE knowledge keys; ghost references from archived
//! items and telemetry never inflate the numerator (ratio <= 1.0).

use agent_memory_core::entity_graph_nav::coverage_split;
use std::collections::HashSet;

#[test]
fn coverage_split_counts_only_live_knowledge_keys() {
    let all_keys: Vec<String> = vec![
        "amem/a".into(),
        "amem/b".into(),
        "workspace/activity/ledger/1".into(),
        "workspace/activity/gate/2".into(),
        "workspace/activity/ledger/3".into(),
    ];
    let covered: HashSet<String> = [
        "amem/a",
        "amem/b",
        "amem/ghost-archived",
        "workspace/activity/ledger/1",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let (knowledge, telemetry, covered_knowledge) = coverage_split(&all_keys, &covered);
    assert_eq!((knowledge, telemetry, covered_knowledge), (2, 3, 2));
    assert!(
        covered_knowledge <= knowledge,
        "ratio must never exceed 1.0"
    );
    let ratio = covered_knowledge as f64 / knowledge as f64;
    assert!((ratio - 1.0).abs() < 1e-12);

    // Control: without the ghost and without telemetry the count is the same two live keys.
    let clean: HashSet<String> = ["amem/a", "amem/b"].iter().map(|s| s.to_string()).collect();
    assert_eq!(coverage_split(&all_keys, &clean), (2, 3, 2));
    // A covered key that is not in all_keys at all is also not counted.
    let only_ghost: HashSet<String> = ["amem/not-live"].iter().map(|s| s.to_string()).collect();
    assert_eq!(coverage_split(&all_keys, &only_ghost), (2, 3, 0));
}
