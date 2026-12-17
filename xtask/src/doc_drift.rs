//! `cargo xtask doc-drift-check` — documentation drift: two rules, both on disk.
//!
//! 1. Every backticked repo-relative path in `HANDOFF.md` must exist.
//! 2. Every relative markdown link in the repository's `.md` files must resolve to a file.
//!
//! Only tokens inside backticks that LOOK like this repository's files are checked (known
//! prefixes, known extensions, no globs/placeholders/URLs). Markdown links are checked outside
//! fenced code blocks; absolute paths, URLs and fragment-only links are ignored.

use std::path::{Path, PathBuf};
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

/// Relative markdown link targets in `md`, skipping fenced code blocks.
pub fn relative_links(md: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_fence = false;
    for line in md.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let mut rest = line;
        while let Some(pos) = rest.find("](") {
            rest = &rest[pos + 2..];
            let Some(end) = rest.find(')') else { break };
            let target = rest[..end].trim();
            rest = &rest[end + 1..];
            if target.is_empty()
                || target.starts_with('#')
                || target.starts_with('/')
                || target.contains("://")
                || target.starts_with("mailto:")
            {
                continue;
            }
            let path_part = target.split('#').next().unwrap_or(target).trim();
            if !path_part.is_empty() {
                out.push(path_part.to_string());
            }
        }
    }
    out
}

fn md_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries =
        std::fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    for entry in entries {
        let path = entry
            .map_err(|e| format!("cannot list {}: {e}", dir.display()))?
            .path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if path.is_dir() {
            if matches!(
                name,
                "target" | ".git" | "_tmp" | "graphify-out" | "node_modules"
            ) {
                continue;
            }
            md_files(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "md") {
            out.push(path);
        }
    }
    Ok(())
}

pub fn run_doc_drift_check(root: &Path) -> ExitCode {
    println!("task\tdoc-drift-check");
    let mut findings: Vec<String> = Vec::new();
    match std::fs::read_to_string(root.join("HANDOFF.md")) {
        Ok(md) => {
            let paths = candidate_paths(&md);
            for p in paths.iter().filter(|p| !root.join(p).exists()) {
                findings.push(format!(
                    "HANDOFF.md names {p}, which does not exist on disk"
                ));
            }
        }
        Err(_) => findings.push("HANDOFF.md: cannot read".to_string()),
    }
    let mut mds = Vec::new();
    if let Err(e) = md_files(root, &mut mds) {
        findings.push(e);
    }
    mds.sort();
    let mut checked = 0usize;
    for md_path in &mds {
        let rel = md_path
            .strip_prefix(root)
            .unwrap_or(md_path)
            .to_string_lossy()
            .replace('\\', "/");
        let Ok(md) = std::fs::read_to_string(md_path) else {
            continue;
        };
        let base = md_path.parent().unwrap_or(root);
        for link in relative_links(&md) {
            checked += 1;
            let target = base.join(&link);
            if !target.exists() {
                findings.push(format!("{rel}: broken relative link {link}"));
            }
        }
    }
    if findings.is_empty() {
        println!("verdict\tOK\tmarkdown_links_checked={checked}");
        println!("RUN OUTCOME: task=doc-drift-check verdict=OK rc=0");
        ExitCode::SUCCESS
    } else {
        for f in &findings {
            println!("finding\tBLOCKED\t{f}");
        }
        println!("verdict\tBLOCKED\tfindings={}", findings.len());
        println!("RUN OUTCOME: task=doc-drift-check verdict=BLOCKED rc=1");
        ExitCode::from(1)
    }
}
