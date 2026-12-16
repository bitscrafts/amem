use super::*;

// -- R2: synthesis_depth --------------------------------------------

#[test]
fn a_synthesis_without_a_depth_tag_has_no_depth() {
    let no_tag = item("s1", "t", "c", &["type:synthesis"]);
    assert_eq!(synthesis_depth(&no_tag), None);

    let two_tags = item(
        "s2",
        "t",
        "c",
        &["type:synthesis", "synthesis-depth:1", "synthesis-depth:2"],
    );
    assert_eq!(synthesis_depth(&two_tags), None);

    let out_of_range = item("s3", "t", "c", &["type:synthesis", "synthesis-depth:9"]);
    assert_eq!(synthesis_depth(&out_of_range), None);

    let fact_item = fact("f1", "t", "c");
    assert_eq!(synthesis_depth(&fact_item), Some(0));

    let valid = item("s4", "t", "c", &["type:synthesis", "synthesis-depth:1"]);
    assert_eq!(synthesis_depth(&valid), Some(1));
}

#[test]
fn a_draft_with_no_citations_is_rejected() {
    let (cluster, _keys) = three_fact_cluster();
    let draft = SynthesisDraft {
        content: long_content("none"),
        cites: vec![],
    };
    assert_eq!(
        validate_draft(&draft, &cluster).unwrap_err(),
        RejectReason::TooFewCitations
    );
}

#[test]
fn a_draft_citing_one_item_is_rejected() {
    let (cluster, keys) = three_fact_cluster();
    let draft = SynthesisDraft {
        content: long_content("one"),
        cites: vec![keys[0].clone()],
    };
    assert_eq!(
        validate_draft(&draft, &cluster).unwrap_err(),
        RejectReason::TooFewCitations
    );
}

#[test]
fn a_draft_citing_two_items_is_rejected() {
    let (cluster, keys) = three_fact_cluster();
    let draft = SynthesisDraft {
        content: long_content("two"),
        cites: vec![keys[0].clone(), keys[1].clone()],
    };
    assert_eq!(
        validate_draft(&draft, &cluster).unwrap_err(),
        RejectReason::TooFewCitations
    );
}

#[test]
fn a_duplicated_citation_counts_once() {
    let (cluster, keys) = three_fact_cluster();
    let draft = SynthesisDraft {
        content: long_content("dup"),
        cites: vec![keys[0].clone(), keys[0].clone(), keys[0].clone()],
    };
    assert_eq!(
        validate_draft(&draft, &cluster).unwrap_err(),
        RejectReason::TooFewCitations
    );
}

#[test]
fn a_citation_outside_the_cluster_rejects_the_draft() {
    let (cluster, keys) = three_fact_cluster();
    let draft = SynthesisDraft {
        content: long_content("outside"),
        cites: vec![
            keys[0].clone(),
            keys[1].clone(),
            keys[2].clone(),
            "f/invented".to_string(),
        ],
    };
    assert_eq!(
        validate_draft(&draft, &cluster).unwrap_err(),
        RejectReason::CitationOutsideCluster
    );
}

#[test]
fn a_valid_draft_builds_a_tagged_item() {
    let (cluster, keys) = three_fact_cluster();
    let draft = SynthesisDraft {
        content: long_content("valid"),
        cites: keys.clone(),
    };
    let built = validate_draft(&draft, &cluster).expect("must validate");
    assert_eq!(built.key, synthesis_key(&cluster));
    assert_eq!(built.metadata.importance, SYNTHESIS_IMPORTANCE);
    let synth_tags: Vec<&String> = built
        .metadata
        .tags
        .iter()
        .filter(|t| *t == "type:synthesis")
        .collect();
    assert_eq!(synth_tags.len(), 1, "exactly one type:synthesis tag");
    assert!(
        built
            .metadata
            .tags
            .contains(&"synthesis-depth:1".to_string())
    );
    let cite_tags: Vec<&String> = built
        .metadata
        .tags
        .iter()
        .filter(|t| t.starts_with(CITES_TAG_PREFIX))
        .collect();
    assert_eq!(cite_tags.len(), 3, "3 cites: tags, got {cite_tags:?}");
}

#[test]
fn a_depth_three_draft_is_rejected() {
    // Members are depth-2 syntheses; the CLUSTER's depth is (wrongly) 3.
    let members = vec![
        synthesis_item("s/a", "t", 2, &["f/a"]),
        synthesis_item("s/b", "t", 2, &["f/b"]),
        synthesis_item("s/c", "t", 2, &["f/c"]),
    ];
    let keys: Vec<String> = members.iter().map(|m| m.key.clone()).collect();
    let cluster = cluster3("t", "alpha", 3, members);
    let draft = SynthesisDraft {
        content: long_content("d3"),
        cites: keys,
    };
    assert_eq!(
        validate_draft(&draft, &cluster).unwrap_err(),
        RejectReason::DepthExceeded
    );
}

#[test]
fn a_depth_two_draft_citing_a_fact_is_rejected() {
    // Cluster depth 2 (should cite depth-1 items), but one member is a
    // depth-0 fact.
    let members = vec![
        synthesis_item("s/a", "t", 1, &["f/x"]),
        synthesis_item("s/b", "t", 1, &["f/y"]),
        fact("f/z", "t", "alpha bravo charlie"),
    ];
    let keys: Vec<String> = members.iter().map(|m| m.key.clone()).collect();
    let cluster = cluster3("t", "alpha", 2, members);
    let draft = SynthesisDraft {
        content: long_content("d2-fact"),
        cites: keys,
    };
    assert_eq!(
        validate_draft(&draft, &cluster).unwrap_err(),
        RejectReason::DepthExceeded
    );
}

#[test]
fn a_concept_shared_by_two_items_forms_no_cluster() {
    let corpus = vec![
        fact("f/1", "t", "sharedconcept other filler text"),
        fact("f/2", "t", "sharedconcept more filler text"),
    ];
    let sel = select_clusters(&corpus, 1);
    assert!(sel.clusters.is_empty());
    assert_eq!(sel.too_common, 0);
}

#[test]
fn depth_two_items_never_form_a_cluster() {
    let corpus: Vec<MemoryItem> = (0..5)
        .map(|i| synthesis_item(&format!("s/{i}"), "t", 2, &[&format!("f/{i}")]))
        .collect();
    // All 5 share the word "sharedconcept" injected via synthesis_item's
    // fixed body — but they are depth-2, so neither depth-1 nor depth-2
    // selection can use them as members.
    assert!(select_clusters(&corpus, 1).clusters.is_empty());
    assert!(select_clusters(&corpus, 2).clusters.is_empty());
}

#[test]
fn ledger_rows_and_hold_items_are_not_members() {
    let mut corpus = vec![];
    for i in 0..3 {
        corpus.push(item(
            &format!("activity/{i}"),
            "t",
            "sharedconcept activity filler text",
            &["type:activity"],
        ));
    }
    for i in 0..3 {
        corpus.push(item(
            &format!("{HOLD_TOPIC}/{i}"),
            HOLD_TOPIC,
            "sharedconcept hold filler text",
            &[],
        ));
    }
    let sel = select_clusters(&corpus, 1);
    assert!(sel.clusters.is_empty(), "clusters: {:?}", sel.clusters);
}

#[test]
fn a_concept_in_too_many_items_is_counted_not_clustered() {
    // Only "sharedconcept" is common to all 17 items; the other two
    // tokens (and every bigram) are unique per item, so exactly one
    // concept is over the cap.
    let corpus: Vec<MemoryItem> = (0..17)
        .map(|i| {
            fact(
                &format!("f/{i}"),
                "t",
                &format!("sharedconcept {} {}", word(i), word(i + 100)),
            )
        })
        .collect();
    let sel = select_clusters(&corpus, 1);
    assert!(sel.clusters.is_empty(), "clusters: {:?}", sel.clusters);
    assert_eq!(sel.too_common, 1, "too_common: {}", sel.too_common);
}

#[test]
fn cluster_selection_is_deterministic() {
    let mut corpus: Vec<MemoryItem> = Vec::new();
    for i in 0..3 {
        corpus.push(fact(
            &format!("f/alpha/{i}"),
            "t",
            &format!("alphaconcept {} filler", word(i)),
        ));
    }
    for i in 0..3 {
        corpus.push(fact(
            &format!("f/beta/{i}"),
            "t",
            &format!("betaconcept {} filler", word(i + 10)),
        ));
    }
    let sel_a = select_clusters(&corpus, 1);

    let mut shuffled = corpus.clone();
    shuffled.reverse();
    let last = shuffled.len() - 1;
    shuffled.swap(0, last);
    let sel_b = select_clusters(&shuffled, 1);

    let names_a: Vec<(String, String, Vec<String>)> = sel_a
        .clusters
        .iter()
        .map(|c| {
            (
                c.topic.clone(),
                c.concept.clone(),
                c.members.iter().map(|m| m.key.clone()).collect(),
            )
        })
        .collect();
    let names_b: Vec<(String, String, Vec<String>)> = sel_b
        .clusters
        .iter()
        .map(|c| {
            (
                c.topic.clone(),
                c.concept.clone(),
                c.members.iter().map(|m| m.key.clone()).collect(),
            )
        })
        .collect();
    assert_eq!(names_a, names_b);
}

#[test]
fn tags_do_not_form_clusters() {
    // Three items whose CONTENT shares no token at all — only their tags
    // (type:fix, pinned) are shared, and tags must not be able to form
    // a cluster on their own (extract_concepts is called with `&[]`).
    let corpus = vec![
        item(
            "f/1",
            "t",
            &format!("{} {} {}", word(0), word(1), word(2)),
            &["type:fix", "pinned"],
        ),
        item(
            "f/2",
            "t",
            &format!("{} {} {}", word(50), word(51), word(52)),
            &["type:fix", "pinned"],
        ),
        item(
            "f/3",
            "t",
            &format!("{} {} {}", word(200), word(201), word(202)),
            &["type:fix", "pinned"],
        ),
    ];
    let sel = select_clusters(&corpus, 1);
    assert!(sel.clusters.is_empty(), "clusters: {:?}", sel.clusters);
}

// -- R12: is_citation_pair ---------------------------------------------

#[test]
fn citation_pair_is_detected_either_direction() {
    let source = fact("f/a", "t", "alpha");
    let synth = synthesis_item("synthesis/t/d1/alpha", "t", 1, &["f/a"]);
    assert!(is_citation_pair(&source, &synth));
    assert!(is_citation_pair(&synth, &source));

    let unrelated = fact("f/b", "t", "beta");
    assert!(!is_citation_pair(&source, &unrelated));
}

// -- spec-08 R12: condensations never form clusters ---------------------

#[test]
fn condensations_never_form_synthesis_clusters() {
    use crate::condense::{CONDENSED_FROM_TAG_PREFIX, CONDENSED_TYPE_TAG, condensed_key};

    // 4 condensations in one topic sharing a bigram — enough members
    // (MIN_CLUSTER_SIZE=3, within MAX_CLUSTER_SIZE=16) that WITHOUT the
    // R12 guard this would form a cluster.
    let corpus: Vec<MemoryItem> = (0..4)
        .map(|i| {
            let original_key = format!("f/{i}");
            item(
                &condensed_key(&original_key),
                "t",
                "sharedbigram_token filler content here",
                &[
                    CONDENSED_TYPE_TAG,
                    &format!("{CONDENSED_FROM_TAG_PREFIX}{original_key}"),
                ],
            )
        })
        .collect();
    let sel = select_clusters(&corpus, 1);
    assert!(sel.clusters.is_empty(), "clusters: {:?}", sel.clusters);
}
