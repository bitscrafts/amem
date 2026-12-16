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
mod part1;
mod part2;
mod part3;
