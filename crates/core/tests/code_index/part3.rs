use super::*;

/// O5 + O6 (Opus full-codebase review 2026-12-16): an empty remote update whose client tree digest
/// matches the stored one returns before any decode ("remote-digest-hit"); a wrong digest does not
/// short-circuit; and on an edit only the changed file's state row is rewritten.
#[test]
fn tree_digest_short_circuits_and_only_changed_states_are_written() {
    let repo = tmp("repo-o5");
    sample_files(&repo);
    let store = tmp("store-o5");
    let (updates, deleted) =
        code_index::collect_updates(&repo, &Default::default()).expect("collect");
    let r1 = {
        let s = RedbStore::open(&store).expect("open");
        code_index::apply_file_facts(&s, "demo", &updates, &deleted).expect("apply")
    };
    assert_eq!(r1.states_written, 2, "cold apply writes both state rows");

    let known: std::collections::BTreeMap<String, String> = {
        let s = RedbStore::open(&store).expect("open");
        s.code_files_for_repo("demo")
            .expect("files")
            .into_iter()
            .map(|(k, v)| (k, v.sha256))
            .collect()
    };
    let digest = code_index::tree_digest(&known, code_index::EXTRACTOR_VERSION);

    let r2 = {
        let s = RedbStore::open(&store).expect("open");
        code_index::apply_file_facts_digest(&s, "demo", &[], &[], Some(&digest)).expect("apply2")
    };
    assert!(r2.skipped_write, "digest hit is a skipped write");
    assert_eq!(r2.source, "remote-digest-hit");
    assert_eq!(r2.states_written, 0);

    let r3 = {
        let s = RedbStore::open(&store).expect("open");
        code_index::apply_file_facts_digest(&s, "demo", &[], &[], Some("bogus")).expect("apply3")
    };
    assert_ne!(
        r3.source, "remote-digest-hit",
        "a wrong digest must take the normal path (control)"
    );

    write(
        &repo,
        "crates/demo/src/calc.rs",
        "pub fn add(a: i32, b: i32) -> i32 { a + b + 1 }\n\npub fn helper() { let _ = add(1, 1); }\n",
    );
    let (u3, d3) = code_index::collect_updates(&repo, &known).expect("collect3");
    assert_eq!(u3.len(), 1, "only calc.rs changed");
    let r4 = {
        let s = RedbStore::open(&store).expect("open");
        code_index::apply_file_facts(&s, "demo", &u3, &d3).expect("apply4")
    };
    assert_eq!(
        r4.states_written, 1,
        "O6: only the changed file's state row is rewritten"
    );
    let _ = std::fs::remove_dir_all(&repo);
    let _ = std::fs::remove_dir_all(&store);
}
