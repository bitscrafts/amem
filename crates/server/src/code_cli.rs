//! `amem index <path>` (spec-33 / NEED-006) — index a codebase into the graph tables of this store.
//!
//! A subcommand of the product binary, in Rust, with no node/python runtime: the code graph is an amem
//! capability, not a script beside it. Output is the project's convention — tab-separated `key<TAB>value`
//! lines, one fact per line — or one JSON object with `--json`.

use std::path::Path;

use agent_memory_core::code_index::{self, IndexReport};
use agent_memory_core::store::RedbStore;

/// Index `path` into the store at `data_dir` under `repo`'s name (the directory name by default).
/// Returns the process exit code: 0 indexed, 2 bad usage or unreadable store.
pub fn run(path: &Path, json: bool, repo: Option<&str>, data_dir: &Path) -> i32 {
    if !path.is_dir() {
        eprintln!(
            "FATAL: {} is not a directory — `amem index` takes the root of the codebase to index",
            path.display()
        );
        return 2;
    }
    if !data_dir.is_absolute() {
        eprintln!(
            "FATAL: --data-dir must be an ABSOLUTE path, got {data_dir:?}. A relative path resolves against the \
             current directory and can silently open the wrong store."
        );
        return 2;
    }
    let root = match path.canonicalize() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("FATAL: cannot resolve {}: {e}", path.display());
            return 2;
        }
    };
    let repo_name = match repo {
        Some(r) => r.to_string(),
        None => match root.file_name().and_then(|n| n.to_str()) {
            Some(n) => n.to_string(),
            None => {
                eprintln!(
                    "FATAL: cannot derive a repo name from {}; pass --repo",
                    root.display()
                );
                return 2;
            }
        },
    };
    let store = match RedbStore::open(data_dir) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("FATAL: cannot open the store at {data_dir:?}: {e}");
            return 2;
        }
    };
    match code_index::index_repo(&store, &root, &repo_name) {
        Ok(report) => {
            if json {
                match serde_json::to_string(&report) {
                    Ok(s) => println!("{s}"),
                    Err(e) => {
                        eprintln!("FATAL: cannot render the report: {e}");
                        return 2;
                    }
                }
            } else {
                print!("{}", code_index::render_report(&report));
            }
            0
        }
        Err(e) => {
            eprintln!("FATAL: index failed: {e}");
            2
        }
    }
}

/// One line of the report, for a caller that wants the counters without parsing JSON.
pub fn summary_line(r: &IndexReport) -> String {
    format!(
        "{}: {} files, {} defs, {} edges, reparsed {}, reused {} in {} ms",
        r.repo, r.files, r.defs, r.edges, r.reparsed, r.reused, r.ms
    )
}
