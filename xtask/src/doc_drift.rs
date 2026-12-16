//! `cargo xtask doc-drift-check` — repo-relative paths named in `HANDOFF.md` must exist on disk.
//!
//! Only tokens inside backticks that LOOK like this repository's files are checked: they start with
//! one of the repo's top-level path prefixes and end in a known file extension (no globs, no
//! placeholders, no URLs). A stale path in the handoff is the first thing an agent trusts and the
//! last thing anybody updates.

use std::path::Path;
use std::process::ExitCode;

const PREFIXES: &[&str] = &[
    "crates/", "docs/", "scripts/", "deploy/", "xtask/", "specs/",
];
const EXTS: &[&str] = &[
    ".rs", ".md", ".sh", ".toml", ".json", ".jsonl", ".py", ".tsv",
];

fn looks_like_path(tok: &str) -> bool {
    if tok.contains(char::is_whitespace)
        || tok.contains('*')
        || tok.contains('{')
        || tok.contains('<')
        || tok.contains('=')
        || tok.contains("://")
        || tok.contains("..")
    {
        return false;
    }
    PREFIXES.iter().any(|p| tok.starts_with(p)) && EXTS.iter().any(|e| tok.ends_with(e))
}

/// Backticked repo-path candidates in `md` (deduplicated, in order of appearance).
pub fn candidate_paths(md: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = md;
    while let Some(start) = rest.find('`') {
        rest = &rest[start + 1..];
        let Some(end) = rest.find('`') else { break };
        let tok = &rest[..end];
        rest = &rest[end + 1..];
        if looks_like_path(tok) && !out.iter().any(|p| p == tok) {
            out.push(tok.to_string());
        }
    }
    out
}

pub fn run_doc_drift_check(root: &Path) -> ExitCode {
    println!("task\tdoc-drift-check");
    let handoff = root.join("HANDOFF.md");
    let Ok(md) = std::fs::read_to_string(&handoff) else {
        println!("verdict\tBLOCKED\tcannot read HANDOFF.md");
        println!("RUN OUTCOME: task=doc-drift-check verdict=BLOCKED rc=1");
        return ExitCode::from(1);
    };
    let paths = candidate_paths(&md);
    let missing: Vec<&String> = paths.iter().filter(|p| !root.join(p).exists()).collect();
    if missing.is_empty() {
        println!("verdict\tOK\tpaths={}", paths.len());
        println!("RUN OUTCOME: task=doc-drift-check verdict=OK rc=0");
        ExitCode::SUCCESS
    } else {
        for p in &missing {
            println!("finding\tBLOCKED\tHANDOFF.md names {p}, which does not exist on disk");
        }
        println!(
            "verdict\tBLOCKED\tpaths={}\tmissing={}",
            paths.len(),
            missing.len()
        );
        println!("RUN OUTCOME: task=doc-drift-check verdict=BLOCKED rc=1");
        ExitCode::from(1)
    }
}
