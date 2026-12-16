//! `cargo xtask <task>` — workspace tasks for this project.
//!
//! WHY AN xtask AND NOT A SHELL SCRIPT
//! Hermes' analysis of this workspace found 13 executable scripts, a per-project
//! spread of shell and Python that no one can enumerate, verify, or keep in step.
//! An xtask collapses that into ONE binary that is part of the workspace: it
//! builds with the code, it is versioned with the code, `cargo xtask` is
//! discoverable from the repo root, and a task that needs to reason about Rust
//! gets the real AST (`syn`) instead of regex guesses.
//!
//! DISCOVERABILITY IS A FEATURE. `USAGE` is the single source of truth for what
//! exists, and `cargo xtask usage-check` proves every declared task is listed and
//! every listed task exists. A task nobody can find is not a task.

mod canary;
mod dead_code;
mod deps;
mod doc_drift;
mod falsify;
mod features;
mod file_size;
mod gate;
mod lint_files;
mod test_task;

use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: cargo xtask <dead-code [--json]|lint|fmt|lint-files [--report] [--update-baseline]|deps-check|doc-drift-check|features|canary|usage-check|test|ci|gate|falsify>";

/// Tasks that exist. Kept beside USAGE so a drift between the two is testable.
const TASKS: &[&str] = &[
    "dead-code",
    "lint",
    "fmt",
    "lint-files",
    "deps-check",
    "doc-drift-check",
    "features",
    "canary",
    "usage-check",
    "test",
    "ci",
    "gate",
    "falsify",
];

fn repo_root() -> PathBuf {
    // `cargo xtask` runs with CWD = the workspace root; be explicit and verify.
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if cwd.join("Cargo.toml").exists() && cwd.join("xtask").is_dir() {
        return cwd;
    }
    // Fall back to this binary's build-time location: <root>/target/<profile>/xtask
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("."));
    let mut d: &std::path::Path = &exe;
    for _ in 0..4 {
        if let Some(p) = d.parent() {
            d = p;
            if d.join("xtask").is_dir() && d.join("Cargo.toml").exists() {
                return d.to_path_buf();
            }
        }
    }
    cwd
}

/// `cargo xtask usage-check`: every task in TASKS appears in USAGE, and every
/// word in USAGE corresponds to a real task. This is the guard against a tool
/// becoming undiscoverable — the same "an unlisted check is not a check" rule the
/// audit skill states.
fn run_usage_check() -> ExitCode {
    let src = include_str!("main.rs");
    let usage_line = src
        .lines()
        .find(|l| l.contains("const USAGE"))
        .unwrap_or_default()
        .to_string();
    let mut problems = Vec::new();
    for t in TASKS {
        // `dead-code` may appear in USAGE as part of the synopsis
        if !usage_line.contains(t) {
            problems.push(format!("task `{t}` is NOT listed in USAGE"));
        }
    }
    // and the reverse: each token in USAGE's <...> should be a known task
    if let Some(start) = usage_line.find('<') {
        if let Some(end) = usage_line[start..].find('>') {
            for tok in usage_line[start + 1..start + end].split('|') {
                let tok = tok.split_whitespace().next().unwrap_or("");
                let bare = tok.trim_start_matches("--");
                if !bare.is_empty()
                    && !TASKS.contains(&bare)
                    && !bare.starts_with("--")
                    && bare != "[--json]"
                {
                    problems.push(format!("USAGE advertises `{tok}` which is not a task"));
                }
            }
        }
    }
    if problems.is_empty() {
        println!("task\tusage-check");
        println!("verdict\tOK");
        println!("tasks\t{}", TASKS.join(","));
        println!(
            "hint\tUSAGE and TASKS agree: every declared task is discoverable and \
             every advertised name exists."
        );
        println!(
            "RUN OUTCOME: task=usage-check verdict=OK tasks={} rc=0",
            TASKS.len()
        );
        return ExitCode::SUCCESS;
    }
    println!("task\tusage-check");
    println!("verdict\tBLOCKED");
    for p in &problems {
        println!("finding\tPROVEN\tusage_drift\t{p}");
    }
    println!(
        "RUN OUTCOME: task=usage-check verdict=BLOCKED problems={} rc=1",
        problems.len()
    );
    ExitCode::from(1)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(task) = args.first().map(String::as_str) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let rest: Vec<String> = args.iter().skip(1).cloned().collect();
    let root = repo_root();

    match task {
        "dead-code" => dead_code::run_dead_code(&root, rest.iter().any(|a| a == "--json")),
        "lint" => gate::run_lint(rest.iter().any(|a| a == "--offline")),
        "fmt" => gate::run_fmt(),
        "lint-files" => lint_files::run_lint_files(&root, &rest),
        "deps-check" => deps::run_deps_check(&root),
        "doc-drift-check" => doc_drift::run_doc_drift_check(&root),
        "features" => features::run_features(&root),
        "canary" => canary::run_canary(),
        "falsify" => falsify::run_falsify(&root),
        "usage-check" => run_usage_check(),
        "test" => test_task::run_test(&rest),
        "ci" => {
            // Aggregate: fail on the first non-zero task. This is the single
            // command a pre-commit hook or a deploy gate runs.
            println!("task\tci");
            let rc = run_usage_check();
            if rc != ExitCode::SUCCESS {
                println!("RUN OUTCOME: task=ci verdict=BLOCKED (usage-check) rc=1");
                return rc;
            }
            // The ZERO gate runs before the audit: if the tree does not meet the
            // lint/format bar, that is the more actionable failure and the audit
            // verdict afterwards would be hard to trust. Same ordering rationale
            // as usage-check first.
            let rc = gate::run_lint(false);
            if rc != ExitCode::SUCCESS {
                println!("RUN OUTCOME: task=ci verdict=BLOCKED (lint) rc=1");
                return rc;
            }
            let rc = gate::run_fmt();
            if rc != ExitCode::SUCCESS {
                println!("RUN OUTCOME: task=ci verdict=BLOCKED (fmt) rc=1");
                return rc;
            }
            let rc = lint_files::run_lint_files(&root, &[]);
            if rc != ExitCode::SUCCESS {
                println!("RUN OUTCOME: task=ci verdict=BLOCKED (lint-files) rc=1");
                return rc;
            }
            let rc = deps::run_deps_check(&root);
            if rc != ExitCode::SUCCESS {
                println!("RUN OUTCOME: task=ci verdict=BLOCKED (deps-check) rc=1");
                return rc;
            }
            let rc = doc_drift::run_doc_drift_check(&root);
            if rc != ExitCode::SUCCESS {
                println!("RUN OUTCOME: task=ci verdict=BLOCKED (doc-drift-check) rc=1");
                return rc;
            }
            // F25 item 11 (Opus full-codebase review 2026-12-16): `ci` lacked the feature check.
            let rc = features::run_features(&root);
            if rc != ExitCode::SUCCESS {
                println!("RUN OUTCOME: task=ci verdict=BLOCKED (features) rc=1");
                return rc;
            }
            let rc = dead_code::run_dead_code(&root, false);
            if rc != ExitCode::SUCCESS {
                println!("RUN OUTCOME: task=ci verdict=BLOCKED (dead-code) rc=1");
                return rc;
            }
            let rc = test_task::run_test(&[]);
            let code = if rc == ExitCode::SUCCESS { 0 } else { 1 };
            println!(
                "RUN OUTCOME: task=ci verdict={} rc={code}",
                if code == 0 { "OK" } else { "BLOCKED" }
            );
            if code == 0 {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        "gate" => {
            // THE DEPLOY GATE (2026-12-13). `ci` certifies the repo; `gate` certifies the thing that is actually
            // running. Two failures cost 40 days: the graph was compiled out of the binary while every repo-side
            // check was green, and `/health` echoed the configuration instead of the capability. So this aggregate
            // adds (a) the feature check, which reads the MANIFEST and the BUILT BINARY, and (b) the live canary,
            // which asks the running service the questions its consumers ask.
            println!("task\tgate");
            let root = repo_root();
            let mut rc = run_usage_check();
            if rc != ExitCode::SUCCESS {
                println!("RUN OUTCOME: task=gate verdict=BLOCKED (usage-check)");
                return rc;
            }
            rc = gate::run_lint(false);
            if rc != ExitCode::SUCCESS {
                println!("RUN OUTCOME: task=gate verdict=BLOCKED (lint)");
                return rc;
            }
            rc = gate::run_fmt();
            if rc != ExitCode::SUCCESS {
                println!("RUN OUTCOME: task=gate verdict=BLOCKED (fmt)");
                return rc;
            }
            rc = lint_files::run_lint_files(&root, &[]);
            if rc != ExitCode::SUCCESS {
                println!(
                    "RUN OUTCOME: task=gate verdict=BLOCKED (lint-files: a file is over the 450-line limit)"
                );
                return rc;
            }
            rc = deps::run_deps_check(&root);
            if rc != ExitCode::SUCCESS {
                println!(
                    "RUN OUTCOME: task=gate verdict=BLOCKED (deps-check: an upward dependency)"
                );
                return rc;
            }
            rc = doc_drift::run_doc_drift_check(&root);
            if rc != ExitCode::SUCCESS {
                println!(
                    "RUN OUTCOME: task=gate verdict=BLOCKED (doc-drift-check: HANDOFF names a path that does not exist)"
                );
                return rc;
            }
            rc = features::run_features(&root);
            if rc != ExitCode::SUCCESS {
                println!(
                    "RUN OUTCOME: task=gate verdict=BLOCKED (features: the configured capability is not in the binary)"
                );
                return rc;
            }
            // F25 item 11: `gate` lacked dead-code and `falsify`; both are deterministic and local.
            rc = dead_code::run_dead_code(&root, false);
            if rc != ExitCode::SUCCESS {
                println!("RUN OUTCOME: task=gate verdict=BLOCKED (dead-code)");
                return rc;
            }
            rc = falsify::run_falsify(&root);
            if rc != ExitCode::SUCCESS {
                println!(
                    "RUN OUTCOME: task=gate verdict=BLOCKED (falsify: a gate could not be shown to go red)"
                );
                return rc;
            }
            rc = test_task::run_test(&[]);
            if rc != ExitCode::SUCCESS {
                println!("RUN OUTCOME: task=gate verdict=BLOCKED (test)");
                return rc;
            }
            rc = canary::run_canary();
            if rc != ExitCode::SUCCESS {
                println!(
                    "RUN OUTCOME: task=gate verdict=BLOCKED (canary: the running service does not answer as promised)"
                );
                return rc;
            }
            println!(
                "RUN OUTCOME: task=gate verdict=OK — now stage what you commit and run: bash ~/.config/git/hooks/gate-pass.sh"
            );
            ExitCode::SUCCESS
        }
        "help" | "--help" | "-h" => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("unknown task `{other}`\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_lists_every_task() {
        for t in TASKS {
            assert!(
                USAGE.contains(t),
                "`{t}` exists but is not discoverable in USAGE"
            );
        }
    }

    #[test]
    fn usage_check_passes_on_this_source() {
        assert_eq!(run_usage_check(), ExitCode::SUCCESS);
    }

    // The counting rules for clippy JSON and rustfmt diffs are tested beside the
    // code they govern (`gate.rs`), where the real output shapes are one file
    // away; this module keeps only the xtask-dispatch invariants.
}
