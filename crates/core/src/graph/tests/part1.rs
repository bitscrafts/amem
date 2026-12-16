use super::*;

#[test]
fn word_like_is_digit_free_and_distinct() {
    let a: Vec<String> = (0..200).map(word_like).collect();
    let b: std::collections::HashSet<&String> = a.iter().collect();
    assert_eq!(a.len(), b.len(), "word_like must produce distinct values");
    for w in &a {
        assert!(!w.chars().any(|c| c.is_ascii_digit()), "{w} has a digit");
        assert!(
            w.len() >= 4,
            "{w} is shorter than 4 chars and the extractor would drop it"
        );
    }
}

// ---------------------------------------------------------------------
// spec-05 part 1 (R1-R3): shape filter, position-ordered sequence,
// expanded stoplist.
// ---------------------------------------------------------------------

/// R2: numeric and hex-like fragments are not concepts.
///
/// These were the measured hubs of the production graph — `2026` had
/// 105,132 edges (78% of all nodes). A normalisation experiment promoted
/// `15t14` / `2026_16t03` / `91d59f_turn` because they are *rare*; rarity
/// is not significance.
#[test]
fn shape_filter_drops_numeric_and_hex_tokens() {
    let concepts = extract_concepts("2026 15t14 91d59f_turn scheduler", &[]);
    assert!(
        concepts.contains(&"scheduler".to_string()),
        "the real word must survive: {concepts:?}"
    );
    for junk in ["2026", "15t14", "91d59f_turn", "15t14_scheduler"] {
        assert!(
            !concepts.contains(&junk.to_string()),
            "{junk} must be filtered out: {concepts:?}"
        );
    }
    // No concept may contain the bare year either (as a unigram or a
    // fragment of a bigram).
    assert!(
        !concepts.iter().any(|c| c.contains("2026")),
        "no concept may contain 2026: {concepts:?}"
    );
}

/// R2 control: ordinary words are untouched by the shape filter, so the
/// rule cannot pass by filtering everything.
#[test]
fn shape_filter_keeps_ordinary_words() {
    let concepts = extract_concepts("scheduler pooling alpha", &[]);
    for word in ["scheduler", "pooling", "alpha"] {
        assert!(
            concepts.contains(&word.to_string()),
            "{word} must survive the shape filter: {concepts:?}"
        );
    }
}

/// A word with one incidental digit is kept (`utf8`, `sha256` would be
/// dropped but `p4` style tokens are not the target); the rules are
/// deliberately blunt only about *junk shapes*.
#[test]
fn shape_filter_keeps_a_word_with_a_single_digit() {
    assert!(passes_shape_filter("block2"));
    assert!(passes_shape_filter("utf8"));
    assert!(!passes_shape_filter("2026"));
    assert!(!passes_shape_filter("15t14"));
    assert!(!passes_shape_filter("91d59f"));
}

/// R1: the sequence is deterministic and position-ordered, unlike a
/// `HashSet` result.
#[test]
fn concept_sequence_is_position_ordered() {
    let text = "process pooling agent scheduling";
    let a = concept_sequence(text, &[]);
    let b = concept_sequence(text, &[]);
    assert_eq!(a, b, "two calls must return the same order");
    // Unigrams appear in textual order.
    let uni: Vec<&String> = a.iter().filter(|c| !c.contains('_')).collect();
    assert_eq!(
        uni,
        vec!["process", "pooling", "agent", "scheduling"],
        "unigrams must follow the text order: {a:?}"
    );
}

/// R1: a bigram sits next to its first token, which is what makes a
/// sliding window able to see containment without a special case.
#[test]
fn a_bigram_is_adjacent_to_its_constituents() {
    let seq = concept_sequence("process pooling agent", &[]);
    let bi = seq
        .iter()
        .position(|c| c == "process_pooling")
        .expect("bigram present");
    // The bigram is emitted immediately after its first token.
    assert_eq!(
        seq[bi - 1],
        "process",
        "a bigram must follow its first token: {seq:?}"
    );
    assert_eq!(seq[bi + 1], "pooling", "then its second token: {seq:?}");
}

/// R1: the set view is exactly the sequence deduplicated, in
/// first-appearance order.
#[test]
fn extract_concepts_equals_the_sequence_as_a_set() {
    let text = "process pooling agent process pooling";
    let seq = concept_sequence(text, &[]);
    let set = extract_concepts(text, &[]);
    let seq_set: HashSet<&String> = seq.iter().collect();
    let set_set: HashSet<&String> = set.iter().collect();
    assert_eq!(seq_set, set_set, "same membership");
    // And the set view has no duplicates.
    assert_eq!(set.len(), set_set.len(), "set view must be deduplicated");
}

/// R3: closed-class words are stopwords.
#[test]
fn stoplist_rejects_closed_class_words() {
    let concepts = extract_concepts("the and of that with into because never", &[]);
    for w in [
        "the", "and", "of", "that", "with", "into", "because", "never",
    ] {
        assert!(
            !concepts.contains(&w.to_string()),
            "{w} must be a stopword: {concepts:?}"
        );
    }
}

/// R3 GUARD: domain words are NOT stopwords.
///
/// They are frequent *because this corpus is about them*. Hardcoding them
/// would hide real structure; part 2's max-df rule is the principled way to
/// handle them. This test exists so a future editor cannot quietly add them.
#[test]
fn domain_words_survive_the_stoplist() {
    let concepts = extract_concepts("model spec agent path", &[]);
    for w in ["model", "spec", "agent", "path"] {
        assert!(
            concepts.contains(&w.to_string()),
            "{w} is a corpus fact and must NOT be a stopword: {concepts:?}"
        );
    }
}

/// R3: the list really did grow (the spec requires >= 140 entries).
#[test]
fn the_stoplist_is_at_least_140_entries() {
    assert!(
        STOPWORDS.len() >= 140,
        "stoplist must have >= 140 entries, has {}",
        STOPWORDS.len()
    );
}

/// R4: the window replaces the clique, so pair count is LINEAR in item
/// length. The old code produced |C|² ordered pairs (~15,000 for a 124
/// concept item); the window produces at most |C|·(WINDOW-1).
#[test]
fn pair_count_is_linear_in_item_length() {
    // 100 concepts: make 100 distinct 4+ char words.
    // Digit-free on purpose: `concept042` contains three digits and the
    // shape filter would drop it, leaving an empty sequence.
    let words: Vec<String> = (0..100).map(word_like).collect();
    let text = words.join(" ");
    let seq = concept_sequence(&text, &[]);
    assert!(
        seq.len() >= 50,
        "the corpus must survive the shape filter or this test is vacuous: got {}",
        seq.len()
    );
    let pairs = window_pairs(&seq);
    // Linear, not quadratic: 100*99/2 = 4950 unordered pairs would be the
    // clique's count; the window caps each position at WINDOW-1 partners.
    assert!(
        pairs.len() <= seq.len() * (WINDOW - 1),
        "expected <= {} pairs, got {} (clique would be ~{})",
        seq.len() * (WINDOW - 1),
        pairs.len(),
        seq.len() * (seq.len() - 1) / 2
    );
    // And it is genuinely smaller than the clique.
    assert!(pairs.len() < seq.len() * (seq.len() - 1) / 2);
}

/// R4: pairs are UNORDERED and counted ONCE per item, so the edge weight
/// is a document co-occurrence count. The clique produced two directed
/// edges per pair and let weight depend on within-item concept order.
#[test]
fn window_pairs_are_unordered_and_counted_once_per_item() {
    let seq = concept_sequence("alpha beta gamma delta", &[]);
    let pairs = window_pairs(&seq);
    // No reversed duplicate.
    for (a, b) in &pairs {
        assert!(a < b, "pair must be in canonical order: ({a}, {b})");
        assert!(
            !pairs.contains(&(b.clone(), a.clone())),
            "reversed duplicate present: ({a}, {b})"
        );
    }
    // Every pair appears exactly once.
    let mut sorted = pairs.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), pairs.len(), "duplicate pairs: {pairs:?}");
}

/// R4: the weight of an edge is the number of DISTINCT items containing
/// both concepts — repeating the same content in one item does not raise
/// the weight above 1, because the pair is emitted once per item.
#[test]
fn an_edge_weight_counts_documents_not_occurrences() {
    let graph = ConceptGraph::new();
    // One item whose concepts repeat.
    graph
        .index_item("alpha beta alpha beta alpha beta", &[])
        .expect("index");
    let inner = graph.inner.read().unwrap();
    let a = inner.node_map["alpha"];
    let b = inner.node_map["beta"];
    let w = inner
        .graph
        .find_edge(a, b)
        .map(|e| *inner.graph.edge_weight(e).unwrap());
    assert_eq!(w, Some(1), "one item must give weight 1, not 3");
    // STRONGER: exactly ONE directed edge must represent this undirected
    // pair, in either direction. Checking only the forward edge passes even
    // if a mirrored reverse edge is ALSO created — discovered by falsifying
    // this test (emitting both directions still left find_edge(a,b) == 1).
    // A doubled pair inflates the graph and makes `related()` report the
    // same neighbour twice.
    let forward = inner.graph.find_edge(a, b).is_some();
    let reverse = inner.graph.find_edge(b, a).is_some();
    assert!(
        forward ^ reverse,
        "exactly one directed edge must represent the unordered pair (forward={forward}, reverse={reverse})"
    );
}

/// R4 control: a SECOND item containing the same pair raises the weight.
/// Without this, the "counts documents" test could pass by never
/// incrementing at all.
#[test]
fn a_second_item_raises_an_edge_weight() {
    let graph = ConceptGraph::new();
    graph.index_item("alpha beta gamma", &[]).expect("index 1");
    graph.index_item("alpha beta delta", &[]).expect("index 2");
    let inner = graph.inner.read().unwrap();
    let a = inner.node_map["alpha"];
    let b = inner.node_map["beta"];
    let w = inner
        .graph
        .find_edge(a, b)
        .map(|e| *inner.graph.edge_weight(e).unwrap());
    assert_eq!(w, Some(2), "two items must give weight 2");
}

/// R5: a concept above the cap is not paired with anything NEW.
///
/// A note on the cap's arithmetic: `df_cap = max(MAX_DF_ABSOLUTE,
/// floor(0.20 * live_items))` with `MAX_DF_ABSOLUTE = 8`, so the FRACTION
/// only binds above 40 live items (floor(0.2*40) = 8). A test on 10 items
/// says nothing about the fraction.
///
/// A note on scope: blocking happens on INSERT, so a concept that crosses
/// the cap part-way through a corpus keeps the edges it earned while rare.
/// Dropping those is [`ConceptGraph::retire_hubs`]'s job (called from
/// consolidation), tested separately below.
#[test]
fn a_concept_above_max_df_is_not_paired_with_new_concepts() {
    let graph = ConceptGraph::new();
    // Item 0: `pervasive` is rare, so it IS paired.
    graph
        .index_item(
            &format!("pervasive {} {}", word_like(0), word_like(600)),
            &[],
        )
        .expect("index");
    // Now saturate the corpus with `pervasive` until it is over the cap.
    for i in 1..60 {
        graph
            .index_item(
                &format!("pervasive {} {}", word_like(i), word_like(i + 500)),
                &[],
            )
            .expect("index");
    }
    let inner = graph.inner.read().unwrap();
    let cap = inner.df_cap();
    assert!(cap < 40, "the fraction must bind: cap={cap}");
    assert!(inner.is_retired_hub("pervasive"), "df must be over the cap");

    // Its FIRST partner (from the item where it was still rare) keeps an
    // edge; a partner introduced only after it was retired has none.
    let early = word_like(0);
    let late = word_like(59);
    let edges_of = |c: &str| -> usize {
        inner
            .node_map
            .get(c)
            .map(|&i| {
                inner
                    .graph
                    .edges_directed(i, petgraph::Direction::Outgoing)
                    .count()
                    + inner
                        .graph
                        .edges_directed(i, petgraph::Direction::Incoming)
                        .count()
            })
            .unwrap_or(0)
    };
    // `late` is a real node but must not be joined to the retired hub.
    if let (Some(&p), Some(&l)) = (inner.node_map.get("pervasive"), inner.node_map.get(&late)) {
        assert!(
            inner.graph.find_edge(p, l).is_none() && inner.graph.find_edge(l, p).is_none(),
            "a retired hub must not gain an edge to a newly seen concept"
        );
    }
    assert!(
        edges_of(&early) > 0,
        "the pre-retirement partner keeps its edge"
    );
}

/// R5 inverse half: `retire_hubs` actually drops a hub's adjacency.
///
/// Without this, blocking on insert alone leaves a retired hub's old edges
/// in place forever — the "grows but never shrinks" failure of C44.
#[test]
fn retire_hubs_drops_a_hubs_existing_adjacency() {
    let graph = ConceptGraph::new();
    graph
        .index_item(
            &format!("pervasive {} {}", word_like(0), word_like(600)),
            &[],
        )
        .expect("index");
    for i in 1..60 {
        graph
            .index_item(
                &format!("pervasive {} {}", word_like(i), word_like(i + 500)),
                &[],
            )
            .expect("index");
    }
    // Before retirement the hub has edges (from when it was rare).
    {
        let inner = graph.inner.read().unwrap();
        let p = inner.node_map.get("pervasive").copied();
        if let Some(p) = p {
            let before = inner
                .graph
                .edges_directed(p, petgraph::Direction::Outgoing)
                .count()
                + inner
                    .graph
                    .edges_directed(p, petgraph::Direction::Incoming)
                    .count();
            assert!(before > 0, "expected pre-retirement edges, got {before}");
        }
    }

    let retired = graph.retire_hubs();
    assert!(retired >= 1, "retire_hubs must act on 'pervasive'");

    let inner = graph.inner.read().unwrap();
    assert!(
        !inner.node_map.contains_key("pervasive") || {
            let p = inner.node_map["pervasive"];
            inner
                .graph
                .edges_directed(p, petgraph::Direction::Outgoing)
                .count()
                == 0
                && inner
                    .graph
                    .edges_directed(p, petgraph::Direction::Incoming)
                    .count()
                    == 0
        },
        "a retired hub must have no adjacency"
    );
}
