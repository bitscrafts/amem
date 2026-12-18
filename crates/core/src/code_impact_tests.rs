//! Tests for the pure code-symbol lookup and callers traversal.

use super::*;

fn ent(name: &str, ty: &str) -> EntityRecord {
    EntityRecord {
        name: name.to_string(),
        entity_type: ty.to_string(),
        description: format!("{ty} {name}"),
        ..Default::default()
    }
}

fn call(caller: &str, callee: &str) -> RelationRecord {
    RelationRecord {
        source: crate::entity_graph::graph_key(caller),
        target: crate::entity_graph::graph_key(callee),
        description: "calls".to_string(),
        kind: RELATION_KIND_CALLS.to_string(),
        ..Default::default()
    }
}

fn graph() -> (Vec<EntityRecord>, Vec<RelationRecord>) {
    let entities = vec![
        ent("amem:crates/a.rs::m::leaf", "CODE_SYMBOL"),
        ent("amem:crates/a.rs::m::mid", "CODE_SYMBOL"),
        ent("amem:crates/b.rs::top", "CODE_SYMBOL"),
        ent("amem:crates/c.rs::unrelated", "CODE_SYMBOL"),
        ent("other:crates/x.rs::leaf", "CODE_SYMBOL"),
        ent("amem:crates/a.rs", "CODE_FILE"),
        ent("amem/corpus/concept", "CONCEPT"),
    ];
    let relations = vec![
        call("amem:crates/a.rs::m::mid", "amem:crates/a.rs::m::leaf"),
        call("amem:crates/b.rs::top", "amem:crates/a.rs::m::mid"),
        RelationRecord {
            source: crate::entity_graph::graph_key("amem:crates/c.rs::unrelated"),
            target: crate::entity_graph::graph_key("amem:crates/a.rs::m::leaf"),
            description: "mentions".to_string(),
            kind: crate::entity_graph::RELATION_KIND_MENTIONS.to_string(),
            ..Default::default()
        },
    ];
    (entities, relations)
}

#[test]
fn symbol_search_filters_type_repo_and_substring() {
    let (e, _) = graph();
    let all = symbol_search(&e, "leaf", None, 10);
    assert_eq!(all.matches.len(), 2, "{:?}", all.matches);
    let scoped = symbol_search(&e, "leaf", Some("amem"), 10);
    assert_eq!(scoped.matches.len(), 1);
    assert_eq!(scoped.matches[0].name, "amem:crates/a.rs::m::leaf");
    assert!(!scoped.truncated);
    let cut = symbol_search(&e, "amem", Some("amem"), 2);
    assert!(cut.truncated, "limit cuts and says so");
    assert_eq!(cut.matches.len(), 2);
    // Non-code entities never match.
    assert!(symbol_search(&e, "concept", None, 10).matches.is_empty());
}

#[test]
fn impact_walks_direct_then_transitive_callers_within_repo() {
    let (e, r) = graph();
    let rep = impact(&e, &r, "leaf", Some("amem"), 2, 10).unwrap();
    assert_eq!(rep.matched, vec!["amem:crates/a.rs::m::leaf".to_string()]);
    assert_eq!(
        rep.direct_callers,
        vec!["amem:crates/a.rs::m::mid".to_string()]
    );
    assert_eq!(
        rep.transitive_callers,
        vec!["amem:crates/b.rs::top".to_string()]
    );
    assert_eq!(
        rep.transitive_callers,
        vec!["amem:crates/b.rs::top".to_string()]
    );
    assert_eq!(
        rep.affected_files,
        vec!["crates/a.rs".to_string(), "crates/b.rs".to_string()]
    );
    assert!(!rep.truncated);
    // The "mentions" edge is not a call; depth=1 returns only direct callers.
    let direct_only = impact(&e, &r, "leaf", Some("amem"), 1, 10).unwrap();
    assert!(direct_only.transitive_callers.is_empty());
    assert!(
        !direct_only
            .direct_callers
            .contains(&"amem:crates/c.rs::unrelated".to_string())
    );
}

#[test]
fn impact_reports_unknown_symbol_as_none_and_truncates_at_limit() {
    let (e, r) = graph();
    assert!(impact(&e, &r, "does-not-exist", None, 2, 10).is_none());
    let rep = impact(&e, &r, "leaf", Some("amem"), 3, 1).unwrap();
    assert_eq!(rep.direct_callers.len() + rep.transitive_callers.len(), 1);
    assert!(rep.truncated, "limit cutting callers must be visible");
    // Repo scoping limits the resolved symbols: unscoped "leaf" matches both repos (control).
    let unscoped = impact(&e, &r, "leaf", None, 1, 10).unwrap();
    assert_eq!(unscoped.matched.len(), 2, "{:?}", unscoped.matched);
    let scoped = impact(&e, &r, "leaf", Some("amem"), 1, 10).unwrap();
    assert_eq!(scoped.matched.len(), 1);
    // A caller in another repo is still reported when the symbol is matched.
    let mut r2 = r.clone();
    r2.push(call("other:crates/x.rs::leaf", "amem:crates/a.rs::m::leaf"));
    let with_cross = impact(&e, &r2, "leaf", Some("amem"), 1, 10).unwrap();
    assert!(
        with_cross
            .direct_callers
            .iter()
            .any(|n| n.starts_with("other:"))
    );
}

#[test]
fn file_impact_matches_every_symbol_in_the_file_and_none_for_unindexed_files() {
    let (mut e, r) = graph();
    e.push(ent("amem:crates/a.rs::m::sibling", "CODE_SYMBOL"));
    let mut r2 = r.clone();
    r2.push(call(
        "amem:crates/b.rs::top",
        "amem:crates/a.rs::m::sibling",
    ));
    let rep = impact_by_file(&e, &r2, "amem", "crates/a.rs", 1, 10).unwrap();
    assert_eq!(rep.symbol, "amem:crates/a.rs");
    assert_eq!(rep.matched.len(), 3, "{:?}", rep.matched);
    // `mid` lives in crates/a.rs too, so it is part of the matched set, not an outside caller;
    // the caller outside the file is `top` (which calls mid).
    assert_eq!(
        rep.direct_callers,
        vec!["amem:crates/b.rs::top".to_string()]
    );
    assert!(
        rep.transitive_callers.is_empty(),
        "depth=1 stops at direct callers"
    );
    assert!(
        rep.transitive_callers.is_empty(),
        "depth=1 stops at direct callers"
    );
    assert_eq!(
        rep.affected_files,
        vec!["crates/b.rs".to_string()],
        "affected files are the CALLERS' files"
    );
    assert!(impact_by_file(&e, &r2, "amem", "crates/nope.rs", 1, 10).is_none());
    // Control: a symbol in another repo file is not matched by this repo's file path.
    assert!(impact_by_file(&e, &r2, "other", "crates/a.rs", 1, 10).is_none());
}
