//! `cargo xtask deps-check` — the workspace dependency direction.
//!
//! amem's crates form a one-way DAG: `agent-memory-core` <- `agent-memory-mcp` <- `agent-memory-server`
//! (the server depends on both; the mcp crate depends on core; core depends on neither). A crate that
//! points back up the chain creates a cycle or drags a server dependency into the library. The check
//! reads every `crates/*/Cargo.toml` (normal AND dev dependencies) and fails on an upward edge.

use std::path::Path;
use std::process::ExitCode;

/// `(crate directory under crates/, package name, forbidden dependencies)`.
const CRATES: &[(&str, &str, &[&str])] = &[
    (
        "core",
        "agent-memory-core",
        &["agent-memory-mcp", "agent-memory-server"],
    ),
    ("mcp", "agent-memory-mcp", &["agent-memory-server"]),
    ("server", "agent-memory-server", &[]),
];

/// Every `agent-memory-*` dependency key named in `toml` text. The scan is line-based over the whole
/// file: a dependency row is a line whose key (`key = ...`) is an `agent-memory-*` crate. A feature
/// row (`code-index = ["agent-memory-core/..."]`) has a different key, and `name = "agent-memory-*"`
/// is under `[package]`, so neither is mistaken for a dependency.
fn deps_in(toml: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in toml.lines() {
        let t = line.trim();
        if let Some((k, _)) = t.split_once('=')
            && k.trim().starts_with("agent-memory-")
        {
            out.push(k.trim().to_string());
        }
    }
    out
}

pub fn run_deps_check(root: &Path) -> ExitCode {
    println!("task\tdeps-check");
    let mut violations: Vec<String> = Vec::new();
    for (dir, crate_name, forbidden) in CRATES {
        let manifest = root.join("crates").join(dir).join("Cargo.toml");
        let text = match std::fs::read_to_string(&manifest) {
            Ok(t) => t,
            Err(e) => {
                // A manifest that cannot be read must not turn the check into a silent pass.
                violations.push(format!("crates/{dir}/Cargo.toml: cannot read ({e})"));
                continue;
            }
        };
        for dep in deps_in(&text) {
            if forbidden.contains(&dep.as_str()) {
                violations.push(format!(
                    "crates/{dir}/Cargo.toml: {crate_name} depends on {dep} — upward dependency (allowed DAG: core <- mcp <- server)"
                ));
            }
        }
    }
    if violations.is_empty() {
        println!("verdict\tOK");
        println!("RUN OUTCOME: task=deps-check verdict=OK rc=0");
        ExitCode::SUCCESS
    } else {
        for v in &violations {
            println!("finding\tBLOCKED\t{v}");
        }
        println!("verdict\tBLOCKED\tfindings={}", violations.len());
        println!("RUN OUTCOME: task=deps-check verdict=BLOCKED rc=1");
        ExitCode::from(1)
    }
}
