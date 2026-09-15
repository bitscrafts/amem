//! Shared test support for `agent-memory-core`'s integration tests.
//!
//! Per this workspace's testing standard (see the project root `CLAUDE.md`
//! "Testing Standards" section and this crate's `../CLAUDE.md` "Testing
//! Rules"), every test that touches the filesystem must use a workspace
//! path under this crate's `_tmp/` directory — never system `/tmp`.

use std::path::PathBuf;

/// Create (and return) a fresh, uniquely-named directory under
/// `agent-memory-core/_tmp/tests/<name>-<uuid>/` for a single test's
/// isolated workspace (redb file, tantivy index dir, concept graph
/// snapshot, etc).
///
/// `name` should be a short, descriptive slug (e.g. the test function
/// name) — a random UUID is appended so parallel `cargo test` runs and
/// repeated local runs never collide.
pub fn tmp_workspace(name: &str) -> PathBuf {
    let unique = uuid::Uuid::new_v4();
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("_tmp")
        .join("tests")
        .join(format!("{name}-{unique}"));
    std::fs::create_dir_all(&dir)
        .unwrap_or_else(|e| panic!("failed to create test workspace {}: {e}", dir.display()));
    dir
}
