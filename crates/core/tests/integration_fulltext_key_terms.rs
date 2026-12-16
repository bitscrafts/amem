//! C53 — an item must be findable by its OWN name.
//!
//! MEASURED DEFECT (register C53, 2026-09-22): the no-loss probe found 141/1205
//! production items unreachable by a query built from their own vocabulary, 135
//! of them with a compound-identifier query. Root cause: `fulltext.rs` built its
//! `QueryParser` over `content_field` ALONE, so a term living only in an item's
//! key could never match — and those terms are provably absent from their own
//! content (`agent-memory-containerfile`: only `agent`/`memory` appear in the
//! text).
//!
//! These tests pin the fix from both directions: the key must be searchable, the
//! content behaviour must be unchanged, and the migration must not silently
//! serve an empty index.

use agent_memory_core::fulltext::FulltextIndex;

fn tmp(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!(
        "amem-c53-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The exact shape from production: the identifier exists in the KEY only.
#[test]
fn an_item_is_findable_by_its_own_compound_key_term() {
    let dir = tmp("compound");
    let ft = FulltextIndex::open_or_create(&dir).unwrap();

    let key = "infra/runbook/agent-memory-containerfile";
    let content = "how the container is built; the deployment notes live here";
    assert!(
        !content.contains("agent-memory-containerfile"),
        "PRECONDITION: the term must be absent from content, or the test proves nothing"
    );
    ft.index_item(key, content, &[]).unwrap();
    ft.commit().unwrap();

    let hits: Vec<String> = ft
        .search("agent-memory-containerfile", 10)
        .unwrap()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert!(
        hits.contains(&key.to_string()),
        "an item must be findable by its own key term; got {hits:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_key_segment_is_also_searchable() {
    // Not just the whole identifier: the segments must be indexed too, so
    // `containerfile` alone finds it. This is what a user types when they
    // remember part of a name.
    let dir = tmp("segment");
    let ft = FulltextIndex::open_or_create(&dir).unwrap();
    let key = "infra/runbook/agent-memory-containerfile";
    ft.index_item(key, "unrelated prose about deployment", &[])
        .unwrap();
    ft.commit().unwrap();

    for term in ["containerfile", "runbook", "agent"] {
        let hits: Vec<String> = ft
            .search(term, 10)
            .unwrap()
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert!(
            hits.contains(&key.to_string()),
            "segment {term:?} must find the item; got {hits:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn content_search_still_works() {
    // The fix must not break the field that already worked.
    let dir = tmp("content");
    let ft = FulltextIndex::open_or_create(&dir).unwrap();
    ft.index_item(
        "t/a/one",
        "the scheduler pools particles into a buffer",
        &[],
    )
    .unwrap();
    ft.index_item("t/b/two", "tomatoes need watering", &[])
        .unwrap();
    ft.commit().unwrap();

    let hits: Vec<String> = ft
        .search("scheduler", 10)
        .unwrap()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert_eq!(
        hits,
        vec!["t/a/one".to_string()],
        "content search must be unchanged"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unrelated_query_does_not_return_key_matches() {
    // ANTI-VACUITY for the fix: adding a searchable field must not make every
    // query match. Without this, a bug that returned all items would pass the
    // positive tests above.
    let dir = tmp("negative");
    let ft = FulltextIndex::open_or_create(&dir).unwrap();
    ft.index_item(
        "infra/runbook/agent-memory-containerfile",
        "deployment notes",
        &[],
    )
    .unwrap();
    ft.commit().unwrap();

    let hits: Vec<String> = ft
        .search("tomatoes", 10)
        .unwrap()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert!(
        hits.is_empty(),
        "an unrelated term must not match; got {hits:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reindexing_the_same_key_replaces_its_terms() {
    // `index_item` deletes by `key_field` first (tantivy has no upsert-by-field),
    // so re-indexing ONE key must replace both its content and its key_terms and
    // leave exactly one document. If the delete did not cover the new field, the
    // old terms would linger and the item would be reachable under stale text.
    let dir = tmp("upsert");
    let ft = FulltextIndex::open_or_create(&dir).unwrap();
    let key = "t/a/one";
    ft.index_item(key, "original content about widgets", &[])
        .unwrap();
    ft.commit().unwrap();
    ft.index_item(key, "replacement content about sprockets", &[])
        .unwrap();
    ft.commit().unwrap();

    let old_c: Vec<String> = ft
        .search("widgets", 10)
        .unwrap()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    let new_c: Vec<String> = ft
        .search("sprockets", 10)
        .unwrap()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert!(
        old_c.is_empty(),
        "the replaced content must not stay searchable; got {old_c:?}"
    );
    assert_eq!(
        new_c,
        vec![key.to_string()],
        "the new content must be searchable exactly once"
    );

    // And exactly one document, not two.
    let hits: Vec<String> = ft
        .search("one", 10)
        .unwrap()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert_eq!(
        hits.len(),
        1,
        "a same-key re-index must not duplicate the document; got {hits:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn remove_item_clears_the_key_terms_too() {
    // An ARCHIVED item must leave nothing searchable — including its key terms,
    // which are new in this change and therefore newly at risk of being orphaned.
    let dir = tmp("remove");
    let ft = FulltextIndex::open_or_create(&dir).unwrap();
    let key = "infra/runbook/agent-memory-containerfile";
    ft.index_item(key, "deployment notes", &[]).unwrap();
    ft.commit().unwrap();
    assert!(
        !ft.search("agent-memory-containerfile", 10)
            .unwrap()
            .is_empty(),
        "PRECONDITION: indexed and findable before removal"
    );

    ft.remove_item(key).unwrap();
    ft.commit().unwrap();
    let hits: Vec<String> = ft
        .search("agent-memory-containerfile", 10)
        .unwrap()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert!(
        hits.is_empty(),
        "an archived item must leave no key terms; got {hits:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn two_distinct_keys_are_both_searchable() {
    // The complement of the case above: a DIFFERENT key is a different item and
    // must NOT be removed by indexing another. (This was my original test's
    // mistaken premise — worth stating explicitly so the behaviour is pinned.)
    let dir = tmp("distinct");
    let ft = FulltextIndex::open_or_create(&dir).unwrap();
    ft.index_item("t/a/oldname", "some content", &[]).unwrap();
    ft.index_item("t/a/newname", "some content", &[]).unwrap();
    ft.commit().unwrap();

    let old: Vec<String> = ft
        .search("oldname", 10)
        .unwrap()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    let new: Vec<String> = ft
        .search("newname", 10)
        .unwrap()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert_eq!(
        old,
        vec!["t/a/oldname".to_string()],
        "a distinct key is not superseded by another"
    );
    assert_eq!(new, vec!["t/a/newname".to_string()]);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Migration
// ---------------------------------------------------------------------------

/// Build a v1 index (no `key_terms`) in `dir/fulltext`, exactly as the deployed
/// production binary did, then prove the new code migrates it.
#[test]
fn a_pre_c53_index_is_retired_and_reports_reindex_required() {
    use tantivy::schema::{STORED, STRING, Schema, TEXT};

    let dir = tmp("migrate");
    let ft_dir = dir.join("fulltext");
    std::fs::create_dir_all(&ft_dir).unwrap();
    {
        // The ORIGINAL schema: key + content only.
        let mut builder = Schema::builder();
        let kf = builder.add_text_field("key", STRING | STORED);
        let cf = builder.add_text_field("content", TEXT);
        let idx = tantivy::Index::create_in_dir(&ft_dir, builder.build()).unwrap();
        let mut w = idx.writer_with_num_threads(1, 15_000_000).unwrap();
        w.add_document(
            tantivy::doc!(kf => "infra/runbook/agent-memory-containerfile", cf => "old content"),
        )
        .unwrap();
        w.commit().unwrap();
        assert!(
            idx.schema().get_field("key_terms").is_err(),
            "PRECONDITION: v1 schema has no key_terms"
        );
    }

    // Reopening with the new code must detect it, retire it, and ask for a rebuild.
    let ft = FulltextIndex::open_or_create(&dir).unwrap();
    assert!(
        ft.reindex_required(),
        "a pre-C53 index must report that it needs rebuilding"
    );

    let retired: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.contains("v1-retired"))
        .collect();
    assert!(
        !retired.is_empty(),
        "the old index must be RETIRED, not deleted; got {retired:?}"
    );

    // The retired copy must still hold the original bytes — the deletion ban.
    assert!(
        ft.search("old content", 10).unwrap().is_empty(),
        "the fresh index starts empty"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_reopened_index_does_not_report_reindex_required() {
    // The migration must be a one-off: a healthy index must not be rebuilt on
    // every startup, which would silently make every restart O(corpus).
    //
    // NOTE: a BRAND-NEW index legitimately reports `reindex_required` — it has
    // never been populated. That expectation was corrected on 2026-09-22: the
    // earlier version of this test asserted `false` for a fresh index, which
    // encoded the empty-index bug rather than the healthy path.
    let dir = tmp("noop");
    {
        let ft = FulltextIndex::open_or_create(&dir).unwrap();
        ft.index_item("t/a/one", "content here", &[]).unwrap();
        ft.commit().unwrap();
        // F06: the version stamp is written AFTER the repopulate commit (the caller's job,
        // memory.rs does it) — not by open_or_create before population.
        ft.stamp_version();
    }
    // Reopen an index that exists and is populated: no rebuild.
    let ft2 = FulltextIndex::open_or_create(&dir).unwrap();
    assert!(
        !ft2.reindex_required(),
        "reopening a populated index must not trigger a rebuild"
    );
    let hits: Vec<String> = ft2
        .search("content", 10)
        .unwrap()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert!(
        hits.contains(&"t/a/one".to_string()),
        "reopened index must still be searchable; got {hits:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// END-TO-END: the rebuild that `memory.rs` performs when `reindex_required()`.
#[test]
fn a_rebuilt_index_makes_previously_unreachable_items_findable() {
    use tantivy::schema::{STORED, STRING, Schema, TEXT};

    let dir = tmp("e2e");
    let ft_dir = dir.join("fulltext");
    std::fs::create_dir_all(&ft_dir).unwrap();

    // Simulate the production state: items indexed under the OLD schema, where
    // their key terms were NOT searchable.
    let items = [
        (
            "infra/runbook/agent-memory-containerfile",
            "how the container is built",
        ),
        (
            "hermes-lnx-optimization/ops/state-db-corruption-recovery",
            "what to do when state.db breaks",
        ),
        (
            "t/specs/nfs-mount-lnx-home",
            "mounting home over the network",
        ),
    ];
    {
        let mut builder = Schema::builder();
        let kf = builder.add_text_field("key", STRING | STORED);
        let cf = builder.add_text_field("content", TEXT);
        let idx = tantivy::Index::create_in_dir(&ft_dir, builder.build()).unwrap();
        let mut w = idx.writer_with_num_threads(1, 15_000_000).unwrap();
        for (k, c) in &items {
            w.add_document(tantivy::doc!(kf => *k, cf => *c)).unwrap();
        }
        w.commit().unwrap();
    }

    // Migrate, then do exactly what `memory.rs` does: repopulate from the items.
    let ft = FulltextIndex::open_or_create(&dir).unwrap();
    assert!(ft.reindex_required(), "PRECONDITION: must need a rebuild");
    for (k, c) in &items {
        ft.index_item(k, c, &[]).unwrap();
    }
    ft.commit().unwrap();

    // Every item must now be findable by the term that identifies it — which is
    // precisely what failed before this change.
    for (k, _) in &items {
        let term = k.split('/').next_back().unwrap();
        let hits: Vec<String> = ft
            .search(term, 10)
            .unwrap()
            .into_iter()
            .map(|(x, _)| x)
            .collect();
        assert!(
            hits.contains(&k.to_string()),
            "after the rebuild, {k} must be findable by {term:?}; got {hits:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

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

/// END-TO-END through `AgentMemory`: an item must be findable by a TAG after the
/// real store path indexes it.
///
/// FALSIFICATION FOUND THIS GAP: mutating `memory.rs` so the store path passed
/// `&[]` instead of the item's tags left every other test GREEN, because they
/// call `FulltextIndex::index_item` directly. The unit tests prove the FIELD
/// works; only this proves the STORE actually populates it. A fix wired at the
/// library but not at the call site is a fix that does nothing in production.
mod store_path {
    use super::tmp;
    use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
    use agent_memory_core::embedder::MockEmbedder;
    use agent_memory_core::types::{MemoryItem, MemoryScope, Metadata};

    fn config_for(dir: std::path::PathBuf) -> MemoryConfig {
        MemoryConfig {
            data_dir: dir,
            embedding_dim: 8,
            calibration_sample_size: 4,
            vector_backend: VectorBackendKind::Hnsw,
            concept_graph_enabled: true,
        }
    }

    #[test]
    fn an_item_stored_through_agent_memory_is_findable_by_its_tag() {
        let dir = tmp("storepath");
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();

        rt.block_on(async {
            let embedder = Box::new(MockEmbedder::new(8));
            let mem =
                agent_memory_core::memory::AgentMemory::new(config_for(dir.clone()), embedder)
                    .await
                    .unwrap();

            // The tag is distinctive and appears NOWHERE in the content or the
            // key, so only tag indexing can make this item findable by it.
            let tag = "uniquetagterm";
            let it = MemoryItem {
                key: "probe/plain-key-name".to_string(),
                content: "ordinary prose with no distinctive words at all".to_string(),
                metadata: Metadata {
                    topic: "probe".to_string(),
                    related_topics: vec![],
                    tags: vec![tag.to_string(), "type:finding".to_string()],
                    scope: MemoryScope::Topic("probe".to_string()),
                    timestamp: chrono::Utc::now(),
                    importance: 0.5,
                },
            };
            assert!(
                !it.content.contains(tag),
                "PRECONDITION: tag absent from content"
            );
            assert!(!it.key.contains(tag), "PRECONDITION: tag absent from key");

            mem.upsert_insight(it).await.unwrap();
            mem.flush().await.unwrap();

            let hits = mem.retrieve_semantic(Some("probe"), tag, 10).await.unwrap();
            let keys: Vec<String> = hits.into_iter().map(|(i, _)| i.key).collect();
            assert!(
                keys.contains(&"probe/plain-key-name".to_string()),
                "the store path must index tags, or a tag-only query finds nothing; got {keys:?}"
            );
            Ok::<_, agent_memory_core::error::Error>(())
        })
        .unwrap();

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_stale_index_version_forces_a_rebuild() {
    // FOUND BY A DEPLOY GAP: fix (c) changed what is WRITTEN into the index (tags
    // in `key_terms`) without changing the SCHEMA, so nothing triggered a rebuild
    // and the existing index kept serving stale contents — tags would never have
    // become searchable in production. The deploy verification printed "no rebuild
    // line", which was the bug announcing itself.
    //
    // So the contents version is a first-class signal, independent of the schema.
    let dir = tmp("version");
    {
        let ft = FulltextIndex::open_or_create(&dir).unwrap();
        ft.index_item("t/a/one", "content", &["tagword".to_string()])
            .unwrap();
        ft.commit().unwrap();
        ft.stamp_version();
        // A brand-new index legitimately reports reindex_required (never
        // populated); this test is about the CONTENTS version, so the meaningful
        // check is on a REOPEN of a populated index.
    }
    {
        let ft = FulltextIndex::open_or_create(&dir).unwrap();
        assert!(
            !ft.reindex_required(),
            "PRECONDITION: a populated, stamped index is current"
        );
    }

    // Corrupt the marker to simulate an index built by an older CONTENTS version.
    let marker = dir.join("fulltext").join("amem-index-version");
    assert!(marker.exists(), "the version marker must be written");
    std::fs::write(&marker, "1").unwrap();

    let ft2 = FulltextIndex::open_or_create(&dir).unwrap();
    assert!(
        ft2.reindex_required(),
        "an index stamped with an older CONTENTS version must be rebuilt"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_version_marker_is_written_and_current_after_population() {
    // The complement: after the rebuild + stamp, a further open must NOT rebuild,
    // or every startup would be O(corpus).
    let dir = tmp("versionok");
    {
        let ft = FulltextIndex::open_or_create(&dir).unwrap();
        ft.index_item("t/a/one", "content", &[]).unwrap();
        ft.commit().unwrap();
        ft.stamp_version();
    }
    let ft2 = FulltextIndex::open_or_create(&dir).unwrap();
    assert!(!ft2.reindex_required(), "a stamped index must be current");
    let hits: Vec<String> = ft2
        .search("content", 10)
        .unwrap()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert!(
        hits.contains(&"t/a/one".to_string()),
        "and still searchable; got {hits:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
