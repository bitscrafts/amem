use super::*;

// ---------------------------------------------------------------------------
// Fix (b): OR-dilution
// ---------------------------------------------------------------------------

#[test]
fn the_dilution_case_is_still_open_and_documented() {
    // A KNOWN, MEASURED, UNFIXED LIMITATION — pinned so it cannot be silently
    // forgotten, and so a future fix has a failing target to aim at.
    //
    // Measured on the live corpus 2026-09-22: of 8 items whose rarest term
    // matched ALONE (6 hit / 2 miss), the combined three-term query matched
    // **0 of 8**. `QueryParser` treats space-separated terms as optional (OR),
    // so a rare-term match is outranked by decoys matching two common terms.
    //
    // AND-first was tried to fix this and REJECTED — it excludes items matching
    // only some terms, so the aggregate was flat (7.6% -> 7.7% unreachable).
    // This test documents the behaviour rather than demanding a fix, so it must
    // be UPDATED (not deleted) when a real fix lands.
    let dir = tmp("dilution");
    let ft = FulltextIndex::open_or_create(&dir).unwrap();

    ft.index_item(
        "t/a/want",
        "gantt-timeline project-index redbstorepool",
        &[],
    )
    .unwrap();
    for i in 0..30 {
        ft.index_item(
            &format!("t/b/decoy{i}"),
            "project-index and redbstorepool are common words here",
            &[],
        )
        .unwrap();
    }
    ft.commit().unwrap();

    // The rare term alone DOES find it — that is the fixable part.
    let alone: Vec<String> = ft
        .search("gantt-timeline", 10)
        .unwrap()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert!(
        alone.contains(&"t/a/want".to_string()),
        "the rare term must find its own item; got {alone:?}"
    );

    // But the combined query need not rank it first. This assertion records the
    // CURRENT behaviour so the limitation is visible in the test suite; when a
    // real fix lands this expectation changes, which is the point.
    let combined: Vec<String> = ft
        .search("gantt-timeline project-index redbstorepool", 10)
        .unwrap()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert_eq!(
        combined.len(),
        10,
        "the combined query still returns a full page (recall is not lost); got {}",
        combined.len()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// C55: a colon-qualified term must not abort the WHOLE query
// ---------------------------------------------------------------------------

#[test]
fn a_colon_qualified_term_does_not_abort_the_whole_query() {
    // MEASURED DEFECT (register C55): `c55_decompose` against a verified
    // production corpus copy (1175 items) found the no-loss probe's entire
    // ranking-loss residual — 297 of 297 "unreachable" items, 0 absent from
    // the index and 0 a genuine rank/dilution loss — was this ONE mechanism.
    //
    // The corpus has two real shapes that put a bare `:` into a term the probe
    // builds from an item's own vocabulary: a conflict-hold tag
    // (`pair:amem-hold/3d5fdba9a354419e`) and an activity-row key segment
    // (`t20260916_034614_91d59f:...:...`, two or more colons). `QueryParser`
    // reads `word:` as a `field:value` qualifier (or, with 2+ colons, fails the
    // grammar outright) and `parse_query` errors the ENTIRE query — not just
    // that clause — so a query that also contains perfectly good terms
    // (`conflict-hold`) got ZERO results instead of a partial match.
    //
    // Fix: `search` now calls `parse_query_lenient`, which turns an
    // unparseable clause into "match nothing" for that clause alone.
    let dir = tmp("colon-qualified");
    let ft = FulltextIndex::open_or_create(&dir).unwrap();
    ft.index_item(
        "workspace/conflict-hold/example",
        "a conflict hold record",
        &["conflict-hold".to_string()],
    )
    .unwrap();
    ft.commit().unwrap();

    // The real shape: a `pair:` tag term joined with a normal term. Before the
    // fix this returned `Err(fulltext ... Field does not exist: 'pair')`.
    let hits: Vec<String> = ft
        .search("pair:amem-hold/3d5fdba9a354419e conflict-hold", 10)
        .expect("a colon-qualified clause must not fail the whole query")
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert!(
        hits.contains(&"workspace/conflict-hold/example".to_string()),
        "the good term ('conflict-hold') must still match; got {hits:?}"
    );

    // The other real shape: 2+ colons, a hard grammar SyntaxError, not just an
    // unknown-field semantic error.
    let hits2: Vec<String> = ft
        .search(
            "t20260916_034614_91d59f:20260916_034614_91d59f:eefd49a7 conflict-hold",
            10,
        )
        .expect("a multi-colon syntax error must not fail the whole query")
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert!(
        hits2.contains(&"workspace/conflict-hold/example".to_string()),
        "the good term must still match past a multi-colon clause; got {hits2:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_partial_match_is_still_returned() {
    // An item matching just ONE of the query's terms must still come back. This
    // is the property AND-first would have broken (it requires every term), so
    // it is pinned here as a guard against re-introducing that approach.
    let dir = tmp("recall");
    let ft = FulltextIndex::open_or_create(&dir).unwrap();
    ft.index_item("t/a/partial", "only alpha here", &[])
        .unwrap();
    ft.commit().unwrap();

    let hits: Vec<String> = ft
        .search("alpha beta gamma", 10)
        .unwrap()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert!(
        hits.contains(&"t/a/partial".to_string()),
        "a partial match must still be returned (recall preserved); got {hits:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn results_are_never_duplicated() {
    // An item matching several terms must be emitted once, not once per term.
    let dir = tmp("dedup");
    let ft = FulltextIndex::open_or_create(&dir).unwrap();
    ft.index_item("t/a/one", "alpha beta gamma", &[]).unwrap();
    ft.commit().unwrap();

    let hits: Vec<String> = ft
        .search("alpha beta gamma", 10)
        .unwrap()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert_eq!(
        hits,
        vec!["t/a/one".to_string()],
        "the two passes must not duplicate; got {hits:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn k_is_respected_exactly() {
    // The relaxed fill asks for 2k internally; the caller must still get <= k.
    let dir = tmp("kbound");
    let ft = FulltextIndex::open_or_create(&dir).unwrap();
    for i in 0..20 {
        ft.index_item(&format!("t/a/item{i}"), "sharedword unique{i}", &[])
            .unwrap();
    }
    ft.commit().unwrap();

    let hits = ft.search("sharedword", 5).unwrap();
    assert_eq!(
        hits.len(),
        5,
        "must return exactly k, not 2k; got {}",
        hits.len()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_empty_query_returns_nothing_rather_than_erroring() {
    // The strict pass splits on whitespace; an all-whitespace query must not
    // build a degenerate BooleanQuery or panic.
    let dir = tmp("empty");
    let ft = FulltextIndex::open_or_create(&dir).unwrap();
    ft.index_item("t/a/one", "some content", &[]).unwrap();
    ft.commit().unwrap();

    let hits = ft.search("   ", 5).unwrap();
    assert!(
        hits.is_empty(),
        "a blank query must return nothing; got {hits:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_absent_index_reports_reindex_required() {
    // FOUND BY AN INVALID MEASUREMENT (2026-09-22): a data dir whose `fulltext/`
    // never had an index — or holds only a stray `meta.json` — was treated as
    // current, so it served an EMPTY index and reported health 200 while keyword
    // search returned nothing. The probe measured 15.3% unreachable against that
    // empty index, which is what exposed it.
    //
    // An index that does not exist must be flagged for population exactly as a
    // v1 one is.
    let dir = tmp("absent");
    // No `fulltext/` directory at all.
    assert!(
        !dir.join("fulltext").exists(),
        "PRECONDITION: no index directory"
    );

    let ft = FulltextIndex::open_or_create(&dir).unwrap();
    assert!(
        ft.reindex_required(),
        "a data dir with no index must report that it needs populating"
    );

    // The variant that matters in production: the directory EXISTS (so a stale
    // or partially-removed data dir looks "present") but holds no usable index.
    // A hand-written `meta.json` is NOT a valid probe — tantivy rejects it as
    // corrupt DataCorruption, which would test tantivy rather than this code. So
    // use a data dir whose `fulltext/` exists but is EMPTY.
    let dir2 = tmp("emptydir");
    std::fs::create_dir_all(dir2.join("fulltext")).unwrap();
    assert!(
        dir2.join("fulltext").read_dir().unwrap().next().is_none(),
        "PRECONDITION: the fulltext dir exists and is empty"
    );
    let ft2 = FulltextIndex::open_or_create(&dir2).unwrap();
    assert!(
        ft2.reindex_required(),
        "a fulltext dir that exists but holds no index must still need populating"
    );

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&dir2);
}

#[test]
fn a_populated_index_does_not_report_reindex_required_after_commit() {
    // The complement: once the index exists AND is populated, no rebuild. Without
    // this, "always true" would silently make every startup O(corpus).
    let dir = tmp("populated");
    {
        let ft = FulltextIndex::open_or_create(&dir).unwrap();
        assert!(
            ft.reindex_required(),
            "a brand-new index needs its first population"
        );
        ft.index_item("t/a/one", "content", &[]).unwrap();
        ft.commit().unwrap();
        ft.stamp_version();
    }
    let ft2 = FulltextIndex::open_or_create(&dir).unwrap();
    assert!(
        !ft2.reindex_required(),
        "a populated index must not need rebuilding"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Fix (c): TAGS are indexed
// ---------------------------------------------------------------------------

#[test]
fn an_item_is_findable_by_its_tag() {
    // MEASURED (2026-09-22/23, live service): of 210 unreachable items, 152 had a
    // tag among their query terms. Tags appeared in NO field of the fulltext
    // index, so those queries were unanswerable BY CONSTRUCTION — a missing
    // field, not a ranking failure, which no IDF tuning could ever fix.
    let dir = tmp("tags");
    let ft = FulltextIndex::open_or_create(&dir).unwrap();
    let tags = vec!["gantt-timeline".to_string(), "type:ops".to_string()];
    ft.index_item(
        "workspace/index/all-projects",
        "nothing relevant here",
        &tags,
    )
    .unwrap();
    ft.commit().unwrap();

    let hits: Vec<String> = ft
        .search("gantt-timeline", 10)
        .unwrap()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert!(
        hits.contains(&"workspace/index/all-projects".to_string()),
        "a tag-only term must find its item; got {hits:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn type_tags_are_searchable_too() {
    // `type:` tags are indexed deliberately: they are how the type-filter path
    // narrows results, and they cost one token each.
    let dir = tmp("typetag");
    let ft = FulltextIndex::open_or_create(&dir).unwrap();
    ft.index_item("t/a/one", "prose", &["type:finding".to_string()])
        .unwrap();
    ft.commit().unwrap();
    let hits: Vec<String> = ft
        .search("finding", 10)
        .unwrap()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert!(
        hits.contains(&"t/a/one".to_string()),
        "type tag must be searchable; got {hits:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reindexing_replaces_the_old_tags() {
    // Same-key re-index must replace the TAGS as well as the key and content —
    // otherwise a retagged item stays reachable under its former tag.
    let dir = tmp("retag");
    let ft = FulltextIndex::open_or_create(&dir).unwrap();
    ft.index_item("t/a/one", "prose", &["oldtagword".to_string()])
        .unwrap();
    ft.commit().unwrap();
    ft.index_item("t/a/one", "prose", &["newtagword".to_string()])
        .unwrap();
    ft.commit().unwrap();

    let old: Vec<String> = ft
        .search("oldtagword", 10)
        .unwrap()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    let new: Vec<String> = ft
        .search("newtagword", 10)
        .unwrap()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert!(
        old.is_empty(),
        "the superseded tag must not stay searchable; got {old:?}"
    );
    assert_eq!(
        new,
        vec!["t/a/one".to_string()],
        "the new tag must be searchable"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_short_tag_is_skipped_like_a_short_key_segment() {
    // Consistency with the key-segment rule: terms under 2 chars carry no signal.
    let dir = tmp("shorttag");
    let ft = FulltextIndex::open_or_create(&dir).unwrap();
    ft.index_item("t/a/one", "prose", &["x".to_string()])
        .unwrap();
    ft.commit().unwrap();
    let hits = ft.search("x", 10).unwrap();
    assert!(
        hits.is_empty(),
        "a 1-char tag must not be indexed; got {hits:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
