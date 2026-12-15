//! `cargo xtask lint` / `cargo xtask fmt` — the ZERO gate.
//!
//! WHY THIS EXISTS
//!
//! clippy and fmt were driven to zero on 2026-09-25, and `CLAUDE.md` was
//! corrected to say so. But nothing in the repository CHECKED it: the specs
//! encoded `clippy <= 29` / `fmt <= 169` as exit criteria, and those still pass
//! at zero. That is the hazard — a criterion that passes whether the number is
//! 0 or 29 does not protect the number. With no gate asserting zero, the next
//! change can add warnings and every existing criterion still exits 0, and the
//! debt re-accretes while the gates report OK.
//!
//! A gate that cannot fail is not a gate. These two can.
//!
//! WHY THE CLIPPY SIDE PARSES JSON AND NOT TEXT (a real bug, not a preference)
//!
//! The first version of this gate counted lines that START with `warning` or
//! `error`. It reported `findings=0` while a known warning was present, and the
//! falsification test that planted that warning is what caught it. Measured
//! cause: in `--message-format=short` a diagnostic begins with a FILE PATH, not
//! the level —
//!
//!   crates/core/src/client.rs:521:9: warning: unused variable: `unused`: help: ...
//!
//! — so the counter matched nothing and the gate was a **silent zero**: a green
//! verdict that could not go red. That is the exact failure class this whole
//! workspace keeps finding (register C70's share-rate, C66's crashing probe, the
//! Python `0.0`-is-falsy port bug), and text-shape guessing is its cause.
//!
//! The fix is structural: read clippy's machine-readable output
//! (`--message-format=json`) and count `compiler-message` records by their
//! `level` field. There is no format to guess at, and — importantly — a line
//! that fails to parse is now REPORTED rather than silently dropped, so a future
//! format change is loud instead of turning the gate green.
//!
//! TWO THINGS THE FEATURE SET CHANGES
//!
//! `--all-features` is passed deliberately. The default feature set is EMPTY
//! (`default = []`), and real code lives behind `client`, `llm`, `qdrant` and
//! `fastembed-onnx`. A gate on default features alone would skip that code
//! entirely — a warning in `client.rs` would be invisible to it. The gate must
//! lint what actually ships, so it lints every configuration.
//!
//! DUPLICATES ARE MEASURED, NOT IGNORED. `--all-targets` compiles a library both
//! as a lib and as a lib-test, so the same diagnostic is emitted twice (cargo's
//! own summary says `generated 1 warning (1 duplicate)`). Counting raw records
//! would inflate the number and make "is it zero?" ambiguous. Diagnostics are
//! therefore de-duplicated by (level, message, primary location), and BOTH
//! numbers are printed so the raw and distinct counts can be compared.

use std::collections::BTreeSet;
use std::process::{Command, ExitCode};

/// One parsed diagnostic, reduced to the fields that make it distinct.
#[derive(PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Finding {
    level: String,
    code: String,
    message: String,
    /// `file:line:col` of the primary span, or empty when there is none.
    at: String,
}

/// The result of one shelled-out gate command.
struct GateRun {
    label: &'static str,
    /// True if the process exited 0.
    ok: bool,
    /// DISTINCT findings.
    findings: usize,
    /// Raw finding records seen, before de-duplication.
    raw: usize,
    /// Non-empty output lines that were not valid diagnostics. A non-zero value
    /// means we could not interpret the output and the verdict must not be
    /// trusted as a pass.
    unparsed: usize,
    /// Kept only when the gate fails.
    tail: String,
}

fn short_tail(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(25);
    lines[start..].join("\n")
}

fn report(runs: &[GateRun], task: &str) -> ExitCode {
    let mut blocked = false;
    for r in runs {
        println!("task\t{}", r.label);
        if r.ok && r.findings == 0 && r.unparsed == 0 {
            println!("verdict\tOK\tfindings=0\traw=0");
        } else {
            blocked = true;
            let why = if r.unparsed > 0 {
                "output could not be interpreted (see the unparsed lines)"
            } else if !r.ok {
                "the command failed (build error, or it could not run to completion)"
            } else {
                "findings above zero"
            };
            println!(
                "verdict\tBLOCKED\tfindings={}\traw={}\t{why}",
                r.findings, r.raw
            );
            for line in r.tail.lines() {
                println!("  {line}");
            }
        }
    }
    let code = if blocked { 1 } else { 0 };
    println!(
        "RUN OUTCOME: task={task} verdict={} rc={code}",
        if blocked { "BLOCKED" } else { "OK" }
    );
    if blocked {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// `cargo xtask lint` — clippy must report exactly zero DISTINCT diagnostics.
pub fn run_lint(offline: bool) -> ExitCode {
    let mut args: Vec<&str> = vec![
        "clippy",
        "--workspace",
        "--all-targets",
        "--all-features",
        "--message-format=json",
    ];
    if offline {
        args.push("--offline");
    }
    let out = match Command::new("cargo").args(&args).output() {
        Ok(o) => o,
        Err(e) => {
            // A gate that cannot start must not read as a pass (C66: a crashing
            // probe is not a green probe).
            eprintln!("xtask: could not run `cargo clippy`: {e}");
            return ExitCode::from(4);
        }
    };
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    let ok = out.status.success();

    let mut distinct: BTreeSet<Finding> = BTreeSet::new();
    let mut raw = 0usize;
    let mut unparsed_lines: Vec<String> = Vec::new();
    for line in stdout.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            // Unparseable stdout is REPORTED, never dropped: a silent skip here
            // is how the first version of this gate went green.
            unparsed_lines.push(line.chars().take(120).collect());
            continue;
        };
        if v.get("reason").and_then(|r| r.as_str()) != Some("compiler-message") {
            continue;
        }
        let Some(msg) = v.get("message") else {
            continue;
        };
        let level = msg.get("level").and_then(|l| l.as_str()).unwrap_or("");
        // `note` and `help` are attached advice, not findings of their own.
        if level != "warning" && level != "error" {
            continue;
        }
        raw += 1;
        let code = msg
            .get("code")
            .and_then(|c| c.get("code"))
            .and_then(|c| c.as_str())
            .unwrap_or("")
            .to_string();
        let message = msg
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("")
            .to_string();
        // The primary span is what a human needs to locate it.
        let at = msg
            .get("spans")
            .and_then(|s| s.as_array())
            .and_then(|arr| {
                arr.iter().find(|sp| {
                    sp.get("is_primary")
                        .and_then(|p| p.as_bool())
                        .unwrap_or(false)
                })
            })
            .map(|sp| {
                format!(
                    "{}:{}",
                    sp.get("file_name").and_then(|f| f.as_str()).unwrap_or("?"),
                    sp.get("line_start").and_then(|l| l.as_u64()).unwrap_or(0)
                )
            })
            .unwrap_or_default();
        distinct.insert(Finding {
            level: level.to_string(),
            code,
            message,
            at,
        });
    }

    // The human-readable tail: prefer clippy's own rendering when it failed,
    // otherwise summarise the distinct findings so a failure is actionable.
    let tail = if ok && distinct.is_empty() && unparsed_lines.is_empty() {
        String::new()
    } else if !ok {
        short_tail(&stderr)
    } else if !unparsed_lines.is_empty() {
        let mut s = String::from("unparsed output lines that were not JSON diagnostics:\n");
        for l in unparsed_lines.iter().take(10) {
            s.push_str(&format!("  {l}\n"));
        }
        s
    } else {
        let mut s = String::from("distinct diagnostics:\n");
        for f in distinct.iter().take(20) {
            s.push_str(&format!(
                "  [{}] {}{} {}\n",
                f.level,
                f.at,
                if f.code.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", f.code)
                },
                f.message
            ));
        }
        if distinct.len() > 20 {
            s.push_str(&format!("  ... and {} more\n", distinct.len() - 20));
        }
        s
    };

    let run = GateRun {
        label: "lint(clippy)",
        ok,
        findings: distinct.len(),
        raw,
        unparsed: unparsed_lines.len(),
        tail,
    };
    let hint = if run.findings == 0 && run.ok && run.unparsed == 0 {
        "clippy is at ZERO across all targets and all features. Keep it there: \
         fix a new warning at its root cause, never with #[allow]."
    } else {
        "clippy must be ZERO. Fix each diagnostic at its ROOT CAUSE — never add \
         #[allow]. See register C86 and CLAUDE.md."
    };
    println!("hint\t{hint}");
    report(&[run], "lint")
}

/// Is this line a rustfmt diff header?
///
/// Measured shapes: `Diff in <path> at line N:` (older rustfmt) and
/// `Diff in <path>:<line>:` (newer). Both start with `Diff in `.
fn fmt_finding(line: &str) -> bool {
    line.trim_start().starts_with("Diff in ")
}

/// `cargo xtask fmt` — rustfmt must leave the tree exactly as it is.
///
/// rustfmt has no stable machine-readable mode, so the count is textual. That is
/// safe HERE in a way it was not for clippy, because `--check` signals failure
/// through its EXIT CODE as well: even if the count were wrong, a non-zero exit
/// still blocks. The exit code is the floor; the count is the detail.
pub fn run_fmt() -> ExitCode {
    let out = match Command::new("cargo")
        .args(["fmt", "--all", "--", "--check"])
        .output()
    {
        Ok(o) => o,
        Err(e) => {
            eprintln!("xtask: could not run `cargo fmt`: {e}");
            return ExitCode::from(4);
        }
    };
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let ok = out.status.success();
    let findings = combined.lines().filter(|l| fmt_finding(l)).count();
    let tail = if ok && findings == 0 {
        String::new()
    } else {
        short_tail(&combined)
    };

    let run = GateRun {
        label: "fmt(rustfmt)",
        ok,
        findings,
        raw: findings,
        unparsed: 0,
        tail,
    };
    let hint = if findings == 0 && ok {
        "fmt is at ZERO hunks. `cargo fmt --all` writes no changes."
    } else {
        "fmt must be ZERO. Run `cargo fmt --all`, then READ THE DIFF before \
         committing it — a blanket reformat is only safe if it is layout-only."
    };
    println!("hint\t{hint}");
    report(&[run], "fmt")
}

/// Exposed for the self-test: the JSON message shape clippy emits.
#[cfg(test)]
pub(crate) fn finding_from_json(line: &str) -> Option<Finding> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    if v.get("reason").and_then(|r| r.as_str()) != Some("compiler-message") {
        return None;
    }
    let msg = v.get("message")?;
    let level = msg.get("level").and_then(|l| l.as_str()).unwrap_or("");
    if level != "warning" && level != "error" {
        return None;
    }
    Some(Finding {
        level: level.to_string(),
        code: msg
            .get("code")
            .and_then(|c| c.get("code"))
            .and_then(|c| c.as_str())
            .unwrap_or("")
            .to_string(),
        message: msg
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("")
            .to_string(),
        at: msg
            .get("spans")
            .and_then(|s| s.as_array())
            .and_then(|arr| {
                arr.iter().find(|sp| {
                    sp.get("is_primary")
                        .and_then(|p| p.as_bool())
                        .unwrap_or(false)
                })
            })
            .map(|sp| {
                format!(
                    "{}:{}",
                    sp.get("file_name").and_then(|f| f.as_str()).unwrap_or("?"),
                    sp.get("line_start").and_then(|l| l.as_u64()).unwrap_or(0)
                )
            })
            .unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // The counting rules are the whole instrument. The FIRST version of the
    // clippy rule was a silent zero — it counted lines starting with `warning`,
    // but clippy's short format begins a diagnostic with a FILE PATH, so it
    // counted 0 while a warning was present. The falsification test caught that
    // (and its first attempt was itself a dud, because the planted warning was
    // behind a feature this workspace does not enable by default). These cases
    // pin the replacement rule against real clippy JSON.

    #[test]
    fn a_warning_is_a_finding() {
        let line = r#"{"reason":"compiler-message","message":{"level":"warning","code":{"code":"unused_variables"},"message":"unused variable: `unused`","spans":[{"file_name":"crates/core/src/client.rs","line_start":521,"is_primary":true}]}}"#;
        let f = finding_from_json(line).expect("a warning must parse as a finding");
        assert_eq!(f.level, "warning");
        assert_eq!(f.code, "unused_variables");
        assert_eq!(f.at, "crates/core/src/client.rs:521");
    }

    #[test]
    fn an_error_is_a_finding() {
        let line = r#"{"reason":"compiler-message","message":{"level":"error","code":null,"message":"cannot find value `y`","spans":[{"file_name":"src/x.rs","line_start":7,"is_primary":true}]}}"#;
        let f = finding_from_json(line).expect("an error must parse as a finding");
        assert_eq!(f.level, "error");
        assert_eq!(f.at, "src/x.rs:7");
    }

    /// `note` / `help` records accompany a diagnostic; counting them would
    /// inflate the number and make "is it zero" ambiguous.
    #[test]
    fn notes_and_helps_are_not_findings() {
        for level in ["note", "help", "failure-note"] {
            let line = format!(
                r#"{{"reason":"compiler-message","message":{{"level":"{level}","message":"x","spans":[]}}}}"#
            );
            assert!(
                finding_from_json(&line).is_none(),
                "level `{level}` must not count as a finding"
            );
        }
    }

    /// Build noise is not a diagnostic, and must never be counted.
    #[test]
    fn non_diagnostic_records_are_ignored() {
        let artifact = r#"{"reason":"compiler-artifact","package_id":"x","target":{"name":"y"}}"#;
        assert!(finding_from_json(artifact).is_none());
        let build_script = r#"{"reason":"build-script-executed","package_id":"x"}"#;
        assert!(finding_from_json(build_script).is_none());
        assert!(finding_from_json("    Finished `dev` profile in 7.45s").is_none());
    }

    /// The duplicate rule: `--all-targets` emits the same diagnostic twice (lib
    /// and lib-test), so the same finding must collapse to one.
    #[test]
    fn the_same_diagnostic_twice_is_one_finding() {
        let line = r#"{"reason":"compiler-message","message":{"level":"warning","code":{"code":"dead_code"},"message":"function is never used","spans":[{"file_name":"src/a.rs","line_start":3,"is_primary":true}]}}"#;
        let a = finding_from_json(line).unwrap();
        let b = finding_from_json(line).unwrap();
        assert_eq!(a, b, "identical diagnostics must compare equal");
        let set: std::collections::BTreeSet<Finding> = [a, b].into_iter().collect();
        assert_eq!(set.len(), 1, "the duplicate must collapse to one finding");
    }

    #[test]
    fn rustfmt_findings_are_counted_by_diff_header() {
        assert!(fmt_finding(
            "Diff in /projects/amem/crates/core/src/lib.rs:12:"
        ));
        assert!(fmt_finding(
            "Diff in /projects/amem/xtask/src/gate.rs at line 53:"
        ));
        assert!(!fmt_finding("--- a/crates/core/src/lib.rs"));
        assert!(!fmt_finding("+fn run_gate("));
        assert!(!fmt_finding(""));
    }
}
