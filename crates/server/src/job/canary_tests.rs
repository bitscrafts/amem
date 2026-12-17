//! Tests for the canary verdict helpers: an empty graph answer is never a success.

use super::*;

#[test]
fn graph_context_with_entities_is_ok_and_empty_is_red() {
    let (ok, d) = judge_graph_context(200, r#"{"entities":[{"name":"a"}],"relations":[]}"#);
    assert!(ok, "{d}");
    let (ok, d) = judge_graph_context(200, r#"{"entities":[],"graph":"empty"}"#);
    assert!(!ok, "200 with zero entities must be RED: {d}");
    assert!(d.contains("ZERO entities"));
    let (ok, d) = judge_graph_context(404, "{}");
    assert!(!ok);
    assert!(d.contains("entity-graph"));
}

#[test]
fn topics_zero_is_red_and_nonzero_is_ok() {
    let (ok, _) = judge_topics(200, r#"{"topics":["a","b"],"count":2}"#);
    assert!(ok);
    let (ok, d) = judge_topics(200, r#"{"topics":[],"count":0}"#);
    assert!(!ok, "{d}");
    assert!(d.contains("count=0"));
    let (ok, d) = judge_topics(404, "{}");
    assert!(!ok);
    assert!(d.contains("404"));
}

#[test]
fn pct_encodes_reserved_characters() {
    assert_eq!(pct("workspace"), "workspace");
    assert_eq!(pct("a:b/c"), "a%3Ab%2Fc");
}
