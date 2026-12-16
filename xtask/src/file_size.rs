//! The 450-line file limit: one counter (physical lines, `wc -l`) and one per-file ratchet.
//!
//! Every `.rs` file under `crates/` (sources, tests and examples alike; `target/` skipped) is
//! measured. A file over the limit may only exist if the baseline lists it, and a listed file may
//! never grow; a listed file that came down to the limit (or vanished) must leave the baseline.
//! `--update-baseline` creates the baseline on first use and afterwards only lowers or removes.
//! (Port of the pi-improved xtask ratchet, adapted to this workspace.)

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Per-file limit, in physical lines.
pub const LIMIT: usize = 450;
/// The checked-in per-file baseline.
pub const BASELINE: &str = "docs/ops/LINE-LIMIT-BASELINE.tsv";
const HEADER: &str = "path\tlines";

/// Physical lines of one file, as `wc -l` counts them.
pub fn physical_lines(path: &Path) -> Result<usize, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Ok(text.lines().count())
}

/// Every `.rs` file under `root/crates`, as `(relative path, physical lines)`, sorted by path.
pub fn measure(root: &Path) -> Result<Vec<(String, usize)>, String> {
    let mut paths = Vec::new();
    rs_files(&root.join("crates"), &mut paths)?;
    paths.sort();
    paths
        .iter()
        .map(|path| {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(path)
                .display()
                .to_string();
            Ok((rel, physical_lines(path)?))
        })
        .collect()
}

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries =
        std::fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    for entry in entries {
        let path = entry
            .map_err(|e| format!("cannot list {}: {e}", dir.display()))?
            .path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n == "target") {
                continue;
            }
            rs_files(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

/// Reads the path-keyed baseline (`path<TAB>lines`).
pub fn read_baseline(root: &Path) -> Result<BTreeMap<String, usize>, String> {
    let path = root.join(BASELINE);
    let text = std::fs::read_to_string(&path).map_err(|e| {
        format!("file-size: no baseline at {BASELINE} ({e}); create it with `cargo xtask lint-files --update-baseline`")
    })?;
    if text.lines().next().map(str::trim) != Some(HEADER) {
        return Err(format!(
            "file-size: {BASELINE} is not in the {HEADER:?} format"
        ));
    }
    let mut map = BTreeMap::new();
    for line in text.lines().skip(1).filter(|l| !l.trim().is_empty()) {
        let (path, lines) = line
            .split_once('\t')
            .ok_or_else(|| format!("file-size: malformed baseline row {line:?}"))?;
        let lines = lines
            .trim()
            .parse::<usize>()
            .map_err(|e| format!("file-size: malformed baseline count in {line:?}: {e}"))?;
        map.insert(path.trim().to_owned(), lines);
    }
    Ok(map)
}

/// Files over the limit that are unlisted, or listed with a smaller count than they now have.
fn growth(measured: &[(String, usize)], base: &BTreeMap<String, usize>) -> Vec<String> {
    measured
        .iter()
        .filter(|(_, lines)| *lines > LIMIT)
        .filter_map(|(path, lines)| match base.get(path) {
            None => Some(format!(
                "{path}: {lines} lines, over the {LIMIT}-line limit and not in the baseline; split it into a folder module"
            )),
            Some(recorded) if lines > recorded => Some(format!(
                "{path}: {lines} lines, grew past its recorded {recorded}; the baseline only shrinks"
            )),
            Some(_) => None,
        })
        .collect()
}

/// Every refusal of the per-file ratchet: growth, plus listed files at or under the limit or gone.
pub fn violations(measured: &[(String, usize)], base: &BTreeMap<String, usize>) -> Vec<String> {
    let now: BTreeMap<&str, usize> = measured.iter().map(|(p, l)| (p.as_str(), *l)).collect();
    let mut out = growth(measured, base);
    for (path, recorded) in base {
        match now.get(path.as_str()) {
            None => out.push(format!(
                "{path}: listed in the baseline (recorded {recorded}) but no longer exists; remove the entry"
            )),
            Some(lines) if *lines <= LIMIT => out.push(format!(
                "{path}: {lines} lines, at or under the {LIMIT}-line limit but still listed (recorded {recorded}); remove the entry"
            )),
            Some(_) => {}
        }
    }
    out
}

/// Checks the ratchet: fails on every refusal in [`violations`].
pub fn check(root: &Path, measured: &[(String, usize)]) -> Result<(), Vec<String>> {
    let base = read_baseline(root).map_err(|e| vec![e])?;
    let found = violations(measured, &base);
    if found.is_empty() { Ok(()) } else { Err(found) }
}

/// Writes the baseline on first creation; afterwards refuses any addition or raise, and writes only
/// the current over-limit files, so entries that came down to the limit fall away.
pub fn update_baseline(root: &Path, measured: &[(String, usize)]) -> Result<(), Vec<String>> {
    if root.join(BASELINE).is_file() {
        let base = read_baseline(root).map_err(|e| vec![e])?;
        let raised = growth(measured, &base);
        if !raised.is_empty() {
            return Err(raised
                .into_iter()
                .map(|g| format!("refused, the baseline never raises a count: {g}"))
                .collect());
        }
    }
    let over: Vec<(String, usize)> = measured
        .iter()
        .filter(|(_, lines)| *lines > LIMIT)
        .cloned()
        .collect();
    let path = root.join(BASELINE);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| vec![format!("cannot create {}: {e}", parent.display())])?;
    }
    let mut text = String::from(HEADER);
    text.push('\n');
    for (p, lines) in &over {
        text.push_str(&format!("{p}\t{lines}\n"));
    }
    std::fs::write(&path, text)
        .map_err(|e| vec![format!("cannot write {}: {e}", path.display())])?;
    println!(
        "file-size: wrote {BASELINE} ({} over-budget file(s))",
        over.len()
    );
    Ok(())
}
