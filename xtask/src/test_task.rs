//! `cargo xtask test` — the lane's tests run under a task that fails closed.
//!
//! WHY THIS EXISTS
//!
//! `entity_reader`'s 12 unit tests are behind the `entity-graph` cargo feature.
//! Neither `cargo test --workspace` (the default suite) nor `cargo xtask ci`
//! ever enabled that feature, so nothing ran them — measured: `cargo test
//! --workspace` passes 425/0/2 with ZERO `entity_reader::tests::` lines in its
//! output. A contract enforced by nothing is not enforced.
//!
//! WHY TWO INVOCATIONS AND NOT ONE
//!
//! `cargo test --workspace` alone never compiles the feature-gated lane.
//! `cargo test --workspace --features entity-graph` alone does not even
//! compile (`consolidate.rs` reaches a symbol gated behind `llm`). Measured:
//! `--all-features` is the widest combination that both compiles and passes.
//! One invocation cannot prove both "the default build is unchanged" and "the
//! lane's tests ran", so this task runs both and requires both green.
//!
//! WHY THE ANTI-VACUITY CHECK IS MANDATORY, NOT ADVISORY
//!
//! A test selection that matches nothing still makes `cargo test` exit 0 (0
//! tests run, 0 failed). A naive "did the process exit 0" gate would report
//! that as a pass — exactly the class of silent-zero defect this workspace has
//! already paid for once (`xtask::gate`'s clippy-text-parsing bug). The fix
//! here is the same shape as that one: check something structural (the lane's
//! own test names actually appearing in the output) rather than trust an exit
//! code alone.
use std::process::{Command, ExitCode};

/// `cargo xtask test [-- <args forwarded to the feature-scoped run>]`.
pub fn run_test(extra_args: &[String]) -> ExitCode {
    println!("task\ttest");

    let (ok1, out1) = match run_cargo(&["test", "--workspace", "--no-fail-fast"]) {
        Ok(r) => r,
        Err(e) => {
            // A gate that cannot start must not read as a pass (the C66 rule,
            // already applied to `run_lint`/`run_fmt`).
            eprintln!("xtask: could not run `cargo test --workspace`: {e}");
            return ExitCode::from(4);
        }
    };
    println!("task\ttest(workspace)");
    // Cargo's own `test result: ...` lines, verbatim, one per test binary --
    // not just this task's aggregated summary below. A tool that wants to
    // double-check the count itself (this task's own acceptance battery does
    // exactly that) must find cargo's literal phrasing in this command's own
    // output, not just a paraphrase of it.
    print_matching(&out1, "test result:");
    println!(
        "verdict\t{}\t{}",
        if ok1 { "OK" } else { "BLOCKED" },
        summarize_test_results(&out1)
    );
    if !ok1 {
        print_failures(&out1);
    }

    // A leading `--` (the idiomatic separator: "everything after this is
    // forwarded verbatim to the wrapped cargo invocation") is stripped; the
    // remainder is appended directly to the feature-scoped run's own argv, so
    // `cargo xtask test -- --test integration_entity_graph_surface` becomes
    // `cargo test --workspace --all-features --test integration_entity_graph_surface`.
    let forwarded: Vec<&str> = match extra_args.first().map(String::as_str) {
        Some("--") => extra_args[1..].iter().map(String::as_str).collect(),
        _ => extra_args.iter().map(String::as_str).collect(),
    };
    let mut feature_args: Vec<&str> =
        vec!["test", "--workspace", "--all-features", "--no-fail-fast"];
    feature_args.extend(forwarded.iter().copied());

    let (ok2, out2) = match run_cargo(&feature_args) {
        Ok(r) => r,
        Err(e) => {
            eprintln!(
                "xtask: could not run `cargo {}`: {e}",
                feature_args.join(" ")
            );
            return ExitCode::from(4);
        }
    };
    let lane_hits = out2.matches("entity_reader::tests::").count();
    // F25 item 10 (Opus full-codebase review 2026-12-16): anti-vacuity covered ONE lane. These
    // landmarks say the other surfaces' test binaries actually ran under --all-features too.
    const LANDMARKS: &[(&str, &str)] = &[
        ("entity-graph lane", "entity_reader::tests::"),
        ("MCP NEED-015 tools", "tests/need015_tools.rs"),
        (
            "concept-graph flag",
            "tests/integration_concept_graph_flag.rs",
        ),
        (
            "store backup and lease",
            "tests/integration_lease_and_backup.rs",
        ),
    ];
    let mut missing: Vec<(&str, &str)> = Vec::new();
    for (label, marker) in LANDMARKS {
        let hits = out2.matches(marker).count();
        println!("anti-vacuity\t{label}\t{marker}\t{hits}");
        if hits == 0 {
            missing.push((label, marker));
        }
    }
    println!("task\ttest(all-features)");
    // Printed unconditionally, not just on failure: the anti-vacuity
    // guarantee this task exists for (R1/T1.3) is that the lane's own test
    // names are VISIBLE in this command's own output, not merely counted
    // internally and reported as a number nobody can double-check.
    print_matching(&out2, "entity_reader::tests::");
    print_matching(&out2, "test result:");
    println!(
        "verdict\t{}\t{}\tentity_reader_tests={lane_hits}",
        if ok2 { "OK" } else { "BLOCKED" },
        summarize_test_results(&out2)
    );
    if !ok2 {
        print_failures(&out2);
    }

    // MANDATORY, not advisory: no `entity_reader::tests::` line means the
    // lane's contract did not run under this feature combination, whether or
    // not the process itself exited 0.
    if lane_hits == 0 || !missing.is_empty() {
        if !missing.is_empty() {
            eprintln!(
                "xtask: ANTI-VACUITY: `cargo {}` did not show these test landmarks: {missing:?} \
                 — their binaries did not compile or did not run under --all-features.",
                feature_args.join(" ")
            );
        } else {
            eprintln!(
                "xtask: ANTI-VACUITY: `cargo {}` produced NO `entity_reader::tests::` \
                 output -- the entity-graph lane's tests did not compile or did not run \
                 under the `--all-features` combination. A run in which the lane's tests \
                 silently did not execute must never be reported as green.",
                feature_args.join(" ")
            );
        }
        println!("RUN OUTCOME: task=test verdict=BLOCKED reason=anti-vacuity rc=1");
        return ExitCode::from(1);
    }

    let blocked = !ok1 || !ok2;
    println!(
        "RUN OUTCOME: task=test verdict={} rc={}",
        if blocked { "BLOCKED" } else { "OK" },
        if blocked { 1 } else { 0 }
    );
    if blocked {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// Print every line of `out` containing `needle`, verbatim.
fn print_matching(out: &str, needle: &str) {
    for line in out.lines() {
        if line.contains(needle) {
            println!("{line}");
        }
    }
}

/// Print every failure cargo reported, with the reason, regardless of how stdio interleaved (2026-12-15).
///
/// Why this exists: a blocked run used to print only `print_tail`, the last 25 lines of the output — which in a
/// workspace run are the compile lines of the NEXT binary, so the verdict said "1 failed" and nothing said which
/// one. Measured: identifying a single failing test took a dozen gate runs and hours of guessing. A gate that
/// refuses must name the artefact that refused — the same principle as `falsify` naming the planted file.
///
/// Ordering matters here: `run_cargo` concatenates stdout and stderr, so cargo's `Running <binary>` lines (stdout)
/// do NOT sit next to the `test result:` lines (stderr) they belong to. This walks the output order-independently:
/// it prints every `test result: FAILED` line, then every `---- <test> stdout ----` section (which is where the
/// panic's file:line and message live), capped so a broken run cannot flood the log.
fn print_failures(out: &str) {
    let mut printed = 0usize;
    for line in out.lines() {
        if line.trim_start().starts_with("test result: FAILED") {
            println!("{}", line.trim_start());
            printed += 1;
        }
    }
    if printed == 0 {
        println!("(no `test result: FAILED` line — the run failed before a test binary reported)");
    }
    let lines: Vec<&str> = out.lines().collect();
    let mut i = 0usize;
    let mut sections = 0usize;
    while i < lines.len() && sections < 6 {
        if lines[i].starts_with("---- ") && lines[i].contains(" stdout ----") {
            sections += 1;
            for line in lines.iter().skip(i).take(18) {
                println!("{line}");
                if line.trim_start().starts_with("test result:") {
                    break;
                }
            }
            i += 1;
            continue;
        }
        i += 1;
    }
}

fn run_cargo(args: &[&str]) -> std::io::Result<(bool, String)> {
    let out = Command::new("cargo").args(args).output()?;
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok((out.status.success(), combined))
}

/// Aggregate every `test result: ...` line cargo prints (one per test
/// binary, plus doc-tests) into ONE total. Deliberately NOT "the last such
/// line": a workspace run compiles many test binaries, and the doc-tests
/// summary (almost always "0 passed") is very often the last one printed --
/// showing that alone would misreport a run that actually passed hundreds of
/// tests as "0 passed", the exact silent-zero shape this project keeps
/// finding (`xtask::gate`'s clippy-text-parsing bug, C70's share-rate bug).
fn summarize_test_results(out: &str) -> String {
    let mut binaries = 0usize;
    let mut passed = 0usize;
    let mut failed = 0usize;
    for line in out.lines() {
        let line = line.trim_start();
        if !line.starts_with("test result:") {
            continue;
        }
        binaries += 1;
        passed += count_before(line, "passed").unwrap_or(0);
        failed += count_before(line, "failed").unwrap_or(0);
    }
    if binaries == 0 {
        return "<no `test result:` line -- the run may have failed before any test ran>"
            .to_string();
    }
    format!(
        "{binaries} test binar{ies} run, {passed} passed, {failed} failed",
        ies = if binaries == 1 { "y" } else { "ies" }
    )
}

/// The integer immediately preceding `word` in `line` (e.g. `count_before("...
/// ok. 3 passed; 0 failed", "passed") == Some(3)`).
fn count_before(line: &str, word: &str) -> Option<usize> {
    let idx = line.find(word)?;
    let before = line[..idx].trim_end();
    let digits_start = before
        .rfind(|c: char| !c.is_ascii_digit())
        .map(|i| i + 1)
        .unwrap_or(0);
    before[digits_start..].parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarize_test_results_aggregates_across_binaries() {
        let out = "\
running 3 tests
test a ... ok

test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out

running 1 test
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out

test result: FAILED. 0 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out
";
        assert_eq!(
            summarize_test_results(out),
            "3 test binaries run, 4 passed, 2 failed"
        );
    }

    /// THE BUG THIS FUNCTION EXISTS TO AVOID: the doc-tests summary line is
    /// almost always the LAST `test result:` line in a workspace run and is
    /// almost always "0 passed" -- taking only the last line would report a
    /// run that passed hundreds of tests as "0 passed".
    #[test]
    fn summarize_test_results_does_not_report_only_the_last_line() {
        let out = "\
test result: ok. 400 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out

   Doc-tests agent_memory_core
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
";
        let summary = summarize_test_results(out);
        assert!(
            summary.contains("400 passed"),
            "must not lose the real count behind the doc-tests' 0: {summary}"
        );
    }

    #[test]
    fn summarize_test_results_reports_absence_rather_than_panicking() {
        let out = "error: could not compile `agent-memory-core`\n";
        assert!(summarize_test_results(out).contains("no `test result:`"));
    }

    #[test]
    fn a_dashdash_separator_is_stripped_before_forwarding() {
        let extra = vec!["--".to_string(), "--test".to_string(), "foo".to_string()];
        let forwarded: Vec<&str> = match extra.first().map(String::as_str) {
            Some("--") => extra[1..].iter().map(String::as_str).collect(),
            _ => extra.iter().map(String::as_str).collect(),
        };
        assert_eq!(forwarded, vec!["--test", "foo"]);
    }

    #[test]
    fn no_separator_forwards_everything_as_is() {
        let extra = vec!["--test".to_string(), "foo".to_string()];
        let forwarded: Vec<&str> = match extra.first().map(String::as_str) {
            Some("--") => extra[1..].iter().map(String::as_str).collect(),
            _ => extra.iter().map(String::as_str).collect(),
        };
        assert_eq!(forwarded, vec!["--test", "foo"]);
    }
}
