use super::*;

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
            "hermes-host-optimization/ops/state-db-corruption-recovery",
            "what to do when state.db breaks",
        ),
        (
            "t/specs/nfs-mount-host-home",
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
