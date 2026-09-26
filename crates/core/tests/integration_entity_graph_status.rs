//! spec-12 R5 / T5.1 — `RedbStore::entity_graph_status` reports COVERAGE, not
//! just counts.
//!
//! Compiled only with the `entity-graph` feature (this test target's
//! `required-features` in `Cargo.toml`): the method under test only exists
//! then. Works directly at the `RedbStore` level (no `AgentMemory`/embedder
//! needed) — items go straight into `ITEMS` via `store_item`, the graph
//! straight into `ENTITY`/`RELATION` via `replace_entity_graph`.

mod test_support;

use agent_memory_core::entity_graph::GraphBuilder;
use agent_memory_core::store::RedbStore;
use agent_memory_core::types::{MemoryItem, MemoryScope, Metadata};

fn item(key: &str) -> MemoryItem {
    MemoryItem {
        key: key.to_string(),
        content: format!("content for {key}"),
        metadata: Metadata {
            topic: "t".to_string(),
            related_topics: vec![],
            tags: vec![],
            scope: MemoryScope::Topic("t".to_string()),
            timestamp: chrono::Utc::now(),
            importance: 0.5,
        },
    }
}

/// A store whose graph covers PART of the corpus: two items in `ITEMS`
/// carry an entity, one does not (an extraction gap, exactly as this
/// project has measured on the real corpus).
#[test]
fn status_reports_coverage_not_just_counts_partial() {
    let dir = test_support::tmp_workspace("entity-graph-status-partial");
    let store = RedbStore::open(&dir).expect("open store");

    store.store_item(&item("item/a")).expect("store a");
    store.store_item(&item("item/b")).expect("store b");
    store
        .store_item(&item("item/c"))
        .expect("store c (no entity)");

    let mut b = GraphBuilder::new();
    b.add_item(
        "item/a",
        &[("Alpha".into(), "TOOL".into(), "the alpha tool".into())],
        &[],
    );
    b.add_item(
        "item/b",
        &[("Beta".into(), "TOOL".into(), "the beta tool".into())],
        &[],
    );
    let (entities, relations, _stats) = b.finish();
    store
        .replace_entity_graph(&entities, &relations)
        .expect("write graph");

    let status = store.entity_graph_status().expect("read status");
    assert_eq!(status.entities, 2);
    assert_eq!(status.items_with_entity, 2, "a and b are covered, c is not");
    assert_eq!(status.items_total, 3, "a, b and c are all in ITEMS");
    assert!(
        (status.coverage_pct() - (200.0 / 3.0)).abs() < 1e-6,
        "coverage must be 2/3, got {}",
        status.coverage_pct()
    );
}

/// The empty-graph case: items exist, but the graph has never been loaded.
/// T5.1's failure mode is a status that OMITS the coverage line (or reports
/// counts only) when there is nothing to count — this asserts the line's
/// numbers are still well-defined: `0/<items> (0.0%)`, never a panic or NaN.
#[test]
fn status_reports_zero_coverage_for_an_empty_graph_rather_than_omitting_it() {
    let dir = test_support::tmp_workspace("entity-graph-status-empty");
    let store = RedbStore::open(&dir).expect("open store");

    store.store_item(&item("item/only")).expect("store item");
    // No `replace_entity_graph` call at all: the graph tables are empty.

    let status = store.entity_graph_status().expect("read status");
    assert_eq!(status.entities, 0);
    assert_eq!(status.relations, 0);
    assert_eq!(status.items_with_entity, 0);
    assert_eq!(status.items_total, 1);
    assert_eq!(
        status.coverage_pct(),
        0.0,
        "an empty graph must report 0.0%, not a panic or NaN"
    );
}
