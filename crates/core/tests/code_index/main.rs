//! spec-33 exit criteria (NEED-006 / NEED-007), on a tiny throwaway repo.
//!
//! Each test builds a two-file crate in a temp directory, indexes it into a fresh redb store, and
//! checks the claim the spec makes — not a paraphrase of it: files parsed, typed edges, the
//! incremental count, inbound edges surviving an edit, a deleted file leaving nothing behind, two
//! repos sharing a store without touching each other (F5), and no `ITEMS` row written for code (F7).

#![cfg(feature = "entity-graph")]

use agent_memory_core::code_index::{self, IndexReport};
use agent_memory_core::store::RedbStore;

use std::path::{Path, PathBuf};

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "amem-codeidx-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("create tmp");
    dir
}

fn write(root: &Path, rel: &str, body: &str) {
    let p = root.join(rel);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).expect("mkdir");
    }
    std::fs::write(&p, body).expect("write");
}

fn sample_files(repo: &Path) {
    write(
        repo,
        "crates/demo/src/lib.rs",
        "pub mod calc;\n\nuse crate::calc::add;\n\npub enum Op { Add, Sub }\n\npub fn run() {\n    let _ = add(1, 2);\n}\n",
    );
    write(
        repo,
        "crates/demo/src/calc.rs",
        "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\npub fn helper() {\n    let _ = add(1, 1);\n}\n\npub enum Mode { Fast, Slow }\n",
    );
}

fn sample_repo() -> (PathBuf, PathBuf) {
    let repo = tmp("repo");
    let store = tmp("store");
    sample_files(&repo);
    (repo, store)
}

fn index(store: &Path, repo: &Path, name: &str) -> IndexReport {
    let s = RedbStore::open(store).expect("open store");
    code_index::index_repo(&s, repo, name).expect("index")
}
mod part1;
mod part2;
mod part3;
