//! `cargo xtask lint-files [--report] [--update-baseline]` — the 450-line file-size gate.
//!
//! Default: the ratchet (see `file_size`). `--report` prints the top files by EFFECTIVE lines
//! (non-blank, non-comment, `#[cfg(test)]` bodies excluded); the enforced metric is the physical
//! count. `--update-baseline` writes the baseline on first use (afterwards it only lowers).

use std::path::Path;
use std::process::ExitCode;

use crate::file_size;

/// Counts non-blank, non-`//` lines, excluding `#[cfg(test)]` module bodies.
pub fn count_effective_lines(src: &str) -> usize {
    let mut count = 0usize;
    let mut in_cfg_test = false;
    let mut cfg_test_depth: isize = 0;
    for line in src.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("#[cfg(test)]") {
            in_cfg_test = true;
            continue;
        }
        if trimmed == "#![cfg(test)]" {
            return 0;
        }
        let opens = trimmed.matches('{').count() as isize;
        let closes = trimmed.matches('}').count() as isize;
        if in_cfg_test {
            if cfg_test_depth == 0 && trimmed.starts_with("#[") {
                continue;
            }
            cfg_test_depth += opens - closes;
            if cfg_test_depth <= 0 {
                in_cfg_test = false;
                cfg_test_depth = 0;
            }
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        count += 1;
    }
    count
}

pub fn run_lint_files(root: &Path, args: &[String]) -> ExitCode {
    println!("task\tlint-files");
    let measured = match file_size::measure(root) {
        Ok(m) => m,
        Err(e) => {
            println!("verdict\tBLOCKED\t{e}");
            println!("RUN OUTCOME: task=lint-files verdict=BLOCKED rc=1");
            return ExitCode::from(1);
        }
    };
    let over = measured
        .iter()
        .filter(|(_, l)| *l > file_size::LIMIT)
        .count();
    if args.iter().any(|a| a == "--update-baseline") {
        match file_size::update_baseline(root, &measured) {
            Ok(()) => {
                println!("verdict\tOK\tover_limit={over}");
                println!("RUN OUTCOME: task=lint-files verdict=OK rc=0");
                return ExitCode::SUCCESS;
            }
            Err(v) => {
                for line in v {
                    println!("finding\tBLOCKED\t{e}", e = line);
                }
                println!("RUN OUTCOME: task=lint-files verdict=BLOCKED rc=1");
                return ExitCode::from(1);
            }
        }
    }
    if args.iter().any(|a| a == "--report") {
        let mut rows: Vec<(usize, usize, String)> = Vec::new();
        for (path, raw) in &measured {
            let src = std::fs::read_to_string(root.join(path)).unwrap_or_default();
            rows.push((count_effective_lines(&src), *raw, path.clone()));
        }
        rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.cmp(&b.2)));
        for (eff, raw, path) in rows.iter().take(20) {
            println!("report\t{eff}\t{raw}\t{path}");
        }
    }
    match file_size::check(root, &measured) {
        Ok(()) => {
            let base = file_size::read_baseline(root).map(|b| b.len()).unwrap_or(0);
            println!(
                "verdict\tOK\tlimit={}\tover_limit={over}\tbaseline={base}",
                file_size::LIMIT
            );
            println!("RUN OUTCOME: task=lint-files verdict=OK rc=0");
            ExitCode::SUCCESS
        }
        Err(v) => {
            for line in v {
                println!("finding\tBLOCKED\t{line}");
            }
            println!("verdict\tBLOCKED\tfindings={}", 1);
            println!("RUN OUTCOME: task=lint-files verdict=BLOCKED rc=1");
            ExitCode::from(1)
        }
    }
}
