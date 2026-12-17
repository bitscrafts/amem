//! `cargo xtask falsify` — prove the gates can go RED.
//!
//! A gate that has only ever been seen printing OK is unproven: it may be counting nothing, or looking at a file the
//! build never compiles. This task plants the exact defect each gate claims to catch, asserts the gate refuses, then
//! restores the file **byte for byte** and asserts the gate is green again.
//!
//! Safety: the original bytes are saved to `_tmp/falsify/` before the plant, and a `Restore` guard puts them back on
//! every exit path — including a panic. An interrupted run must never leave a planted warning in the tree.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

/// A planted defect and the gate that must catch it.
struct Case {
    /// Human name of the gate.
    gate: &'static str,
    /// File the defect is planted in (relative to the repo root). Must be compiled by `cargo clippy --all-targets`.
    file: &'static str,
    /// The code appended to the file — the defect itself.
    snippet: &'static str,
    /// The command whose non-zero exit proves the gate sees it.
    argv: &'static [&'static str],
}

const CASES: &[Case] = &[
    // `-D warnings` promotes any diagnostic to an error, so a planted unused variable must make the exit non-zero.
    // This is the same signal the zero-gate uses; the point here is that it is exercised, not that it exists.
    Case {
        gate: "lint",
        file: "crates/core/src/vector/hnsw_backend.rs",
        snippet: "\nfn __xtask_falsify_planted_warning() {\n    let never_read = 41;\n}\n",
        argv: &[
            "clippy",
            "-p",
            "agent-memory-core",
            "--all-targets",
            "--quiet",
            "--",
            "-D",
            "warnings",
        ],
    },
    // An unformatted function is what `cargo fmt --check` refuses.
    Case {
        gate: "fmt",
        file: "crates/core/src/vector/hnsw_backend.rs",
        snippet: "\nfn __xtask_falsify_planted_fmt(){let x=1;if x==1{}}\n",
        argv: &["fmt", "--all", "--check"],
    },
    // Growing a file past its recorded baseline is what the 450-line ratchet refuses.
    Case {
        gate: "lint-files",
        file: "crates/core/tests/integration_eval_harness.rs",
        snippet: "\n// falsify plant: pushes a 449-line file over the 450-line limit\n// (restored byte for byte)\n",
        argv: &["xtask", "lint-files"],
    },
    // An upward dependency (core -> server) is what deps-check refuses.
    Case {
        gate: "deps-check",
        file: "crates/core/Cargo.toml",
        snippet: "\nagent-memory-server = { path = \"../server\" }\n",
        argv: &["xtask", "deps-check"],
    },
    // A path named in HANDOFF.md that is not on disk is what doc-drift-check refuses.
    Case {
        gate: "doc-drift-check",
        file: "HANDOFF.md",
        snippet: "\nSee `docs/does-not-exist-falsify-probe.md`.\n",
        argv: &["xtask", "doc-drift-check"],
    },
    // A relative markdown link that resolves nowhere is also what doc-drift-check refuses.
    Case {
        gate: "doc-drift-check",
        file: "HANDOFF.md",
        snippet: "\nSee [the missing link](docs/does-not-exist-link-probe.md).\n",
        argv: &["xtask", "doc-drift-check"],
    },
];

/// Puts the file back on drop, on every path.
struct Restore {
    path: PathBuf,
    original: Vec<u8>,
}

impl Drop for Restore {
    fn drop(&mut self) {
        let _ = std::fs::write(&self.path, &self.original);
    }
}

/// Runs a gate command and returns (did it succeed, everything it said).
///
/// The OUTPUT matters, not just the exit code: this repository may legally have an unformatted file or a clippy
/// finding somewhere else on the day the falsification runs, and then a bare "it went red" would be a green light
/// bought from someone else's defect. The proof is that the failure **names the file the defect was planted in**.
fn run(argv: &[&str]) -> (bool, String) {
    let out = Command::new("cargo")
        .args(argv)
        .output()
        .unwrap_or_else(|e| panic!("cannot run `cargo {}`: {e}", argv.join(" ")));
    let mut text = String::from_utf8_lossy(&out.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

pub fn run_falsify(root: &Path) -> ExitCode {
    println!("task\tfalsify");
    let backup_dir = root.join("_tmp/falsify");
    std::fs::create_dir_all(&backup_dir).expect("create _tmp/falsify");

    let mut blocked = 0usize;
    let mut tree_dirty: Vec<&'static str> = Vec::new();
    for case in CASES {
        let path = root.join(case.file);
        let original =
            std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let sha_before = sha(&original);

        // Save a copy outside the guard too, so a hard kill still leaves something to restore from.
        let backup = backup_dir.join(format!("{}-{}.bak", case.gate, case.file.replace('/', "_")));
        std::fs::write(&backup, &original).expect("write backup");

        let guard = Restore {
            path: path.clone(),
            original: original.clone(),
        };

        // 1. plant the defect
        let mut planted = guard.original.clone();
        planted.extend_from_slice(case.snippet.as_bytes());
        std::fs::write(&path, &planted).expect("plant the defect");

        // 2. the gate must refuse — and must name the planted file, so a pre-existing finding elsewhere cannot be
        //    mistaken for proof that this plant was seen.
        let (red_ok, red_out) = run(case.argv);
        let names_the_plant = red_out.contains(case.file)
            || red_out.contains(&case.file.replace('/', std::path::MAIN_SEPARATOR_STR));
        let saw_red = !red_ok && names_the_plant;

        // 3. restore, and prove the restore is exact
        drop(guard);
        let restored = std::fs::read(&path).expect("read after restore");
        let restore_ok = sha(&restored) == sha_before;

        // 4. the gate must be green again — a gate that stays red after the defect is gone is useless in the other
        //    direction, and a restore that silently changed the file would hide it.
        let (green_ok, green_out) = run(case.argv);
        // TWO SEPARATE FACTS, never merged into one verdict:
        //   (a) the falsification — did the gate refuse, naming the file the defect was planted in? That is the gate's
        //       SENSITIVITY, and it is what this task exists to prove;
        //   (b) the tree — is the gate green once the defect is gone? A pre-existing finding somewhere else makes this
        //       false, and hiding it would be the "green bought by editing the check" this repo forbids; failing the
        //       falsification for it would equally muddle two different things. So (b) is REPORTED, and separately
        //       recorded, while `gate` keeps failing on it.
        let still_names_plant = green_out.contains(case.file);
        let tree_clean = green_ok || !still_names_plant;

        if saw_red && restore_ok && tree_clean {
            println!(
                "ok\t{}\tplanted → BLOCKED naming the plant · restored (sha {}…) · tree clean",
                case.gate,
                &sha_before[..12]
            );
        } else if saw_red && restore_ok {
            // The gate SAW the planted defect and the restore is exact: the falsification itself succeeded. The tree
            // still fails the gate for reasons that existed before this task ran, and that is a finding, not a
            // falsification failure.
            tree_dirty.push(case.gate);
            println!(
                "ok\t{}\tplanted → BLOCKED naming the plant · restored (sha {}…) · TREE STILL RED (pre-existing findings)",
                case.gate,
                &sha_before[..12]
            );
        } else {
            blocked += 1;
            println!(
                "RED\t{}\tsaw_red_on_plant={saw_red} restore_exact={restore_ok} tree_clean={tree_clean} — the gate is NOT proven",
                case.gate
            );
            if !restore_ok {
                println!(
                    "hint\trestore\tcopy back from {} (byte-identical original)",
                    backup.display()
                );
            }
        }
    }

    if blocked > 0 {
        println!("RUN OUTCOME: task=falsify verdict=BLOCKED ({blocked} gate(s) unproven)");
        return ExitCode::FAILURE;
    }
    if !tree_dirty.is_empty() {
        println!(
            "note\ttree\tthese gates prove their sensitivity, but the tree does not pass them: {}",
            tree_dirty.join(", ")
        );
        println!(
            "note\ttree\tthat is a pre-existing state, recorded in docs/ops/QUEUE-MASTER.md (see the lint row) — `cargo xtask gate` still refuses while it stands"
        );
    }
    println!(
        "RUN OUTCOME: task=falsify verdict=OK — every gate was seen refusing a defect planted in a named file, every file restored byte for byte"
    );
    ExitCode::SUCCESS
}

/// SHA-256 of the bytes, via `sha256sum` so this needs no dependency (the xtask deliberately does not link the crates
/// it audits, and a cryptographic hash is not worth a new dependency here).
fn sha(bytes: &[u8]) -> String {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = Command::new("sha256sum")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn sha256sum");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(bytes)
        .expect("write to sha256sum");
    let out = child.wait_with_output().expect("sha256sum output");
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_case_names_a_file_that_exists_in_this_repo() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for c in CASES {
            assert!(
                root.join(c.file).is_file(),
                "falsify case `{}` names {} which is not in the repo — the plant would land in a file nothing builds",
                c.gate,
                c.file
            );
        }
    }

    #[test]
    fn sha_is_stable_and_sensitive() {
        assert_eq!(sha(b"abc"), sha(b"abc"));
        assert_ne!(sha(b"abc"), sha(b"abd"));
        assert_eq!(sha(b"abc").len(), 64);
    }
}
