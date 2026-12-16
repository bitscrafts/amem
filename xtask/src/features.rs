//! `cargo xtask features` — is the capability we configured actually IN the binary?
//!
//! WHY THIS EXISTS (2026-12-13): for 40 days the systemd unit set `AGENT_MEMORY_ENTITY_GRAPH=true`, `/v1/health` echoed
//! it back, and the deployed binary had been built without the `entity-graph` feature — so `/v1/memory/:topic/graph-context`
//! answered 404 and 4 667 hook firings logged `graph_chars=0`. Nobody had a check that compared the capability that
//! existed with the capability that was configured, so the two drifted silently for six weeks.
//!
//! Two independent checks, because either alone can be fooled:
//!   1. the MANIFEST — `crates/server/Cargo.toml` must carry `entity-graph` in `default`, so a plain `cargo build`
//!      cannot drop it by omission;
//!   2. the BINARY — the built executable must contain the route string the feature compiles in. A manifest can be
//!      right while the binary in `~/.local/bin` was built months ago from a different tree; only the bytes know.
//!
//! A missing binary is a FAILURE, not a skip: a check that passes because it could not look is the defect this file
//! exists to catch.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// The manifest line that must exist for a plain build to keep the graph.
const MANIFEST: &str = "crates/server/Cargo.toml";

/// A byte string that only a binary compiled WITH `entity-graph` contains: the route path itself.
const FEATURE_MARKER: &[u8] = b"graph-lane";

pub fn run_features(root: &Path) -> ExitCode {
    println!("task\tfeatures");
    let mut blocked = false;

    // 1. the manifest
    let manifest = root.join(MANIFEST);
    match std::fs::read_to_string(&manifest) {
        Ok(text) => {
            let default_line = text
                .lines()
                .find(|l| l.trim_start().starts_with("default ="));
            match default_line {
                Some(line) if line.contains("entity-graph") && line.contains("code-index") => {
                    println!(
                        "ok\tmanifest\t{} — default carries entity-graph and code-index ({})",
                        MANIFEST,
                        line.trim()
                    );
                }
                Some(line) if line.contains("entity-graph") => {
                    blocked = true;
                    println!(
                        "RED\tmanifest\t{} — default is `{}`: a plain `cargo build` compiles CODE INDEXING OUT",
                        MANIFEST,
                        line.trim()
                    );
                    println!("hint\tfix\tmake it `default = [\"entity-graph\", \"code-index\"]`");
                }
                Some(line) => {
                    blocked = true;
                    println!(
                        "RED\tmanifest\t{} — default is `{}`: a plain `cargo build` compiles the graph OUT",
                        MANIFEST,
                        line.trim()
                    );
                    println!(
                        "hint\tfix\tmake it `default = [\"entity-graph\"]` so no build can drop the feature by omission"
                    );
                }
                None => {
                    blocked = true;
                    println!(
                        "RED\tmanifest\t{} — no `default = [...]` line; the feature set is implicit and cannot be gated",
                        MANIFEST
                    );
                }
            }
        }
        Err(e) => {
            blocked = true;
            println!("RED\tmanifest\tcannot read {}: {e}", manifest.display());
        }
    }

    // 2. the binary, wherever this workspace puts it
    let candidates = binary_candidates(root);
    let found: Vec<PathBuf> = candidates.into_iter().filter(|p| p.is_file()).collect();
    match found.first() {
        None => {
            blocked = true;
            println!("RED\tbinary\tno built binary found in any candidate path:");
            for c in binary_candidates(root) {
                println!("\t\t  {}", c.display());
            }
            println!(
                "hint\tfix\tbuild it first: cargo build -p agent-memory-server (the feature must be in `default`)"
            );
        }
        Some(path) => {
            match std::fs::read(path) {
                Ok(bytes) => {
                    let has = bytes
                        .windows(FEATURE_MARKER.len())
                        .any(|w| w == FEATURE_MARKER);
                    let has_code = bytes.windows(b"/v1/code/".len()).any(|w| w == b"/v1/code/");
                    if has_code {
                        println!(
                            "ok\tbinary\t{} contains `/v1/code/` — code indexing is compiled in",
                            path.display()
                        );
                    } else {
                        blocked = true;
                        println!(
                            "RED\tbinary\t{} does NOT contain `/v1/code/` — built without the `code-index` feature",
                            path.display()
                        );
                    }
                    if has {
                        println!(
                            "ok\tbinary\t{} contains `{}` — the graph route is compiled in ({} MiB)",
                            path.display(),
                            String::from_utf8_lossy(FEATURE_MARKER),
                            bytes.len() / (1024 * 1024)
                        );
                    } else {
                        blocked = true;
                        println!(
                            "RED\tbinary\t{} does NOT contain `{}` — built without the `entity-graph` feature",
                            path.display(),
                            String::from_utf8_lossy(FEATURE_MARKER)
                        );
                        println!("hint\tfix\trebuild with the feature in `default`, then deploy");
                    }
                    // A second candidate that exists but differs is the deploy-drift question; report it, do not fail.
                    for other in found.iter().skip(1) {
                        let same = std::fs::read(other).map(|b| b == bytes).unwrap_or(false);
                        println!(
                            "{}\talso\t{} {}",
                            if same { "ok" } else { "note" },
                            other.display(),
                            if same {
                                "byte-identical"
                            } else {
                                "DIFFERS from the first — deploy drift?"
                            }
                        );
                    }
                }
                Err(e) => {
                    blocked = true;
                    println!("RED\tbinary\tcannot read {}: {e}", path.display());
                }
            }
        }
    }

    // 3. feature COMBINATIONS compile (F25, Opus full-codebase review 2026-12-16): the gate only ever
    // built `--workspace` and `--workspace --all-features`, so `cargo check -p agent-memory-mcp`
    // without `entity-graph` was broken for months (rmcp's `#[tool_router]` macro expands a
    // reference to every `#[tool]` method in its impl block, so a cfg'd method inside it failed to
    // compile). Each combination is checked here so it cannot regress silently.
    const COMBOS: &[(&str, &[&str])] = &[
        ("agent-memory-core", &["--no-default-features"]),
        (
            "agent-memory-core",
            &["--no-default-features", "--features", "entity-graph"],
        ),
        (
            "agent-memory-core",
            &["--no-default-features", "--features", "code-index"],
        ),
        ("agent-memory-mcp", &["--no-default-features"]),
        (
            "agent-memory-mcp",
            &["--no-default-features", "--features", "entity-graph"],
        ),
        (
            "agent-memory-mcp",
            &["--no-default-features", "--features", "code-index"],
        ),
        ("agent-memory-server", &["--no-default-features"]),
        (
            "agent-memory-server",
            &["--no-default-features", "--features", "entity-graph"],
        ),
        (
            "agent-memory-server",
            &["--no-default-features", "--features", "code-index"],
        ),
    ];
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    for (pkg, flags) in COMBOS {
        let out = std::process::Command::new(&cargo)
            .current_dir(root)
            .arg("check")
            .arg("-q")
            .arg("-p")
            .arg(pkg)
            .args(*flags)
            .output();
        let label = format!("{pkg} {}", flags.join(" "));
        match out {
            Ok(o) if o.status.success() => println!("ok\tcombo\t{label}"),
            Ok(o) => {
                blocked = true;
                let stderr = String::from_utf8_lossy(&o.stderr);
                let first_err = stderr
                    .lines()
                    .find(|l| l.starts_with("error"))
                    .unwrap_or("cargo check failed")
                    .to_string();
                println!("RED\tcombo\t{label} — {first_err}");
                println!("hint\tfix\ta feature combination must compile on its own");
            }
            Err(e) => {
                blocked = true;
                println!("RED\tcombo\t{label} — could not run cargo: {e}");
            }
        }
    }

    if blocked {
        println!("RUN OUTCOME: task=features verdict=BLOCKED");
        return ExitCode::FAILURE;
    }
    println!("RUN OUTCOME: task=features verdict=OK");
    ExitCode::SUCCESS
}

/// Every place this workspace may have put the server binary: the project target dir, the shared sccache target
/// directory this machine uses (`$CARGO_HOME/config.toml`), and the installed copy.
fn binary_candidates(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(td) = std::env::var("CARGO_TARGET_DIR") {
        out.push(PathBuf::from(td).join("debug/amem"));
    }
    out.push(root.join("target/debug/amem"));
    out.push(PathBuf::from("/projects/_cache/targets/debug/amem"));
    if let Ok(home) = std::env::var("HOME") {
        out.push(PathBuf::from(home).join(".local/bin/amem"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_marker_is_the_route_not_the_feature_name() {
        // The route string is what the feature actually compiles in; the feature name alone appears in no binary.
        assert_eq!(String::from_utf8_lossy(FEATURE_MARKER), "graph-lane");
    }

    #[test]
    fn a_manifest_default_without_the_feature_is_detected() {
        let text = "[features]\ndefault = []\nentity-graph = []\n";
        let line = text
            .lines()
            .find(|l| l.trim_start().starts_with("default ="));
        assert!(
            !line.unwrap().contains("entity-graph"),
            "a bare `default = []` must not be read as carrying the feature"
        );
    }
}
