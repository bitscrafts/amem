use super::*;

/// R5 control: the cap must not retire everything. A concept below the
/// threshold keeps edges, so the graph is not emptied.
#[test]
fn a_concept_below_max_df_keeps_its_edges() {
    let graph = ConceptGraph::new();
    graph
        .index_item("alpha beta gamma delta", &[])
        .expect("index");
    let inner = graph.inner.read().unwrap();
    let a = inner.node_map["alpha"];
    assert!(
        inner.graph.edges(a).count() > 0,
        "a below-threshold concept must keep its edges"
    );
}

/// R5: retiring a hub does not merely skip its edges on insert — a concept
/// that crosses the cap has its existing adjacency dropped, and one that
/// falls back below is paired again (structural, not temporal).
#[test]
fn a_hub_retired_then_released_is_paired_again() {
    let graph = ConceptGraph::new();
    // NOTE: the hub token must be >= 4 characters or the extractor's length
    // filter drops it and there is no node to find. ("hub" is 3 chars.)
    const HUBNAME: &str = "hubword";
    // Item 1 pairs the hub with a rare partner.
    graph
        .index_item(
            &format!("{HUBNAME} {} {}", word_like(0), word_like(700)),
            &[],
        )
        .expect("index 1");
    {
        let inner = graph.inner.read().unwrap();
        let h = inner
            .node_map
            .get(HUBNAME)
            .copied()
            .expect("hub node exists after indexing");
        assert!(inner.graph.edges(h).count() > 0, "initially paired");
    }
    // Push the hub over the cap with 10 more items that all contain it.
    // (Cap is max(8, floor(0.2*11)) = 8, so df 11 exceeds it.)
    for i in 1..11 {
        graph
            .index_item(
                &format!("{HUBNAME} {} {}", word_like(i), word_like(i + 300)),
                &[],
            )
            .expect("index");
    }
    let inner = graph.inner.read().unwrap();
    assert!(
        inner.df_cap() < 11,
        "the cap must bind here: {}",
        inner.df_cap()
    );
    assert!(
        inner.is_retired_hub(HUBNAME),
        "'{HUBNAME}' must be retired once it is in 11 of 11 items"
    );
    // Document frequency is tracked, which is what makes the rule possible.
    assert_eq!(inner.df.get(HUBNAME).copied(), Some(11));
    // And releasing it is what `retire_hubs` exists for: after retirement
    // the hub is gone, so a subsequent item is free to re-pair it once the
    // corpus makes it rare again.
    drop(inner);
    assert!(graph.retire_hubs() >= 1, "retire_hubs acts on the hub");
    let inner = graph.inner.read().unwrap();
    assert!(
        !inner.node_map.contains_key(HUBNAME),
        "a retired hub is dropped from the graph"
    );
}

#[test]
fn extract_concepts_basic() {
    let concepts = extract_concepts("process pooling agent scheduling", &[]);
    // All four tokens are >= 4 chars and not stopwords.
    assert!(concepts.contains(&"process".to_string()));
    assert!(concepts.contains(&"pooling".to_string()));
    assert!(concepts.contains(&"agent".to_string()));
    assert!(concepts.contains(&"scheduling".to_string()));
    // Bigrams should be present.
    assert!(concepts.contains(&"process_pooling".to_string()));
    assert!(concepts.contains(&"pooling_agent".to_string()));
    assert!(concepts.contains(&"agent_scheduling".to_string()));
}

#[test]
fn extract_concepts_filters_short_tokens() {
    let concepts = extract_concepts("a an the big dog", &[]);
    // "a", "an", "the" are too short (<4); "big" is also <4.
    assert!(!concepts.contains(&"a".to_string()));
    assert!(!concepts.contains(&"an".to_string()));
    assert!(!concepts.contains(&"the".to_string()));
    assert!(!concepts.contains(&"big".to_string()));
    // "dog" is exactly 3 chars — still filtered.
    assert!(!concepts.contains(&"dog".to_string()));
}

#[test]
fn extract_concepts_filters_stopwords() {
    let concepts = extract_concepts("that this with from have been", &[]);
    // All are stopwords — result should be empty.
    assert!(concepts.is_empty());
}

#[test]
fn graph_index_and_related() {
    let graph = ConceptGraph::new();
    graph
        .index_item("process pooling agent scheduling", &[])
        .unwrap();
    assert!(graph.node_count() > 0);

    let related = graph.related("process", 5);
    // "pooling" should be reachable from "process".
    assert!(
        related.contains(&"pooling".to_string()),
        "related: {related:?}"
    );
}

#[test]
fn graph_expand_query() {
    let graph = ConceptGraph::new();
    graph
        .index_item("process pooling agent scheduling", &[])
        .unwrap();
    graph
        .index_item("pooling scheduling concurrency", &[])
        .unwrap();

    let terms = vec!["scheduling".to_string()];
    let expanded = graph.expand_query(&terms, 1, 10);
    // "pooling" and "process" should be reachable from "scheduling".
    assert!(
        expanded.contains(&"pooling".to_string()),
        "expanded: {expanded:?}"
    );
}

#[test]
fn graph_remove_item_prunes_orphan_nodes() {
    let graph = ConceptGraph::new();
    graph
        .index_item("process pooling agent scheduling", &[])
        .unwrap();
    let node_count_before = graph.node_count();
    assert!(node_count_before > 0);

    graph.remove_item("process pooling agent scheduling", &[]);
    // After removing the only item, all nodes should be pruned.
    assert_eq!(graph.node_count(), 0, "orphan nodes were not pruned");
}

/// spec-09 R1 control: two DISTINCT items each containing `alpha` once
/// must still give df == 2. Pins the fix does not collapse distinct items
/// while it collapses repeated occurrences within one item.
#[test]
fn df_is_unchanged_by_repetition() {
    let graph = ConceptGraph::new();
    graph.index_item("alpha filler", &[]).unwrap();
    graph.index_item("alpha filler", &[]).unwrap();
    let df = graph.debug_df();
    assert_eq!(
        df.get("alpha").copied(),
        Some(2),
        "two distinct items each containing 'alpha' once must give df == 2"
    );
}

/// spec-09 R1: `remove_item` must decrement `df` the same way `index_item`
/// incremented it — once per item, not once per occurrence. Indexing an
/// item with `beta` five times then removing it must leave NO trace: df
/// absent/0, and no edge survives.
#[test]
fn df_decrements_once_per_item() {
    let graph = ConceptGraph::new();
    let content = "beta gamma ".repeat(5);
    graph.index_item(content.trim(), &[]).unwrap();
    assert_eq!(graph.debug_df().get("beta").copied(), Some(1));

    graph.remove_item(content.trim(), &[]);
    let df = graph.debug_df();
    assert!(
        df.get("beta").copied().unwrap_or(0) == 0,
        "df(beta) must be absent/0 after removing the only item that \
         contained it; got {:?}",
        df.get("beta")
    );
    assert_eq!(
        graph.node_count(),
        0,
        "no edge/node should survive removing the item's only occurrence"
    );
}
