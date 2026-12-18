//! `amem job code-refresh` — incremental refresh of the code graph (spec-45, DEF-067 part A).
//!
//! The graph must never be stale when an agent asks "what does this change touch?": a systemd
//! timer runs this job every two minutes and git hooks can call it with `--path <repo>` right
//! after a commit. It reuses the remote index path (`amem index --base-url …`): the tree is walked
//! and hashed locally, only changed files are parsed and POSTed, deletions are propagated.
//!
//! Exit 0 when every target refreshed · 1 when at least one failed · 2 on setup error.

use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::code_cli::IndexArgs;

pub struct Args {
    pub url: String,
    pub token: Option<String>,
    pub paths: Vec<PathBuf>,
    pub repo: Option<String>,
    pub config: Option<PathBuf>,
    pub state_dir: Option<PathBuf>,
}

/// One repository to refresh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub name: String,
    pub path: PathBuf,
}

/// Pure: derive the refresh targets from `--path` arguments and/or the config registry.
/// A single `--path` may be paired with `--repo`; several paths get one repo name each (directory
/// name); with no paths the registry (`code.repos`) is used.
pub fn resolve_targets(
    paths: &[PathBuf],
    repo: Option<&str>,
    registry: &[crate::config_file::CodeRepo],
) -> Result<Vec<Target>, String> {
    if !paths.is_empty() {
        if paths.len() > 1 && repo.is_some() {
            return Err("--repo names one repo; pass several --path without --repo".to_string());
        }
        let mut out = Vec::with_capacity(paths.len());
        for p in paths {
            let name = match repo {
                Some(r) => r.to_string(),
                None => p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or_else(|| format!("cannot derive a repo name from {}", p.display()))?
                    .to_string(),
            };
            out.push(Target {
                name,
                path: p.clone(),
            });
        }
        return Ok(out);
    }
    if repo.is_some() {
        return Err("--repo needs --path (a single repository root)".to_string());
    }
    let out: Vec<Target> = registry
        .iter()
        .map(|r| Target {
            name: r.name.clone(),
            path: PathBuf::from(&r.path),
        })
        .collect();
    if out.is_empty() {
        return Err(
            "no --path given and no code.repos in the config file — nothing to refresh".to_string(),
        );
    }
    Ok(out)
}

/// Resolve the bearer token: argument/env (`AGENT_MEMORY_TOKEN`), then `AGENT_MEMORY_BEARER_TOKEN`,
/// then the config file's `auth.bearer_token`, then `~/.hermes/amem-bearer` (container env).
fn resolve_token(arg_token: Option<String>, cfg_token: Option<String>) -> Option<String> {
    if let Some(t) = arg_token.filter(|t| !t.trim().is_empty()) {
        return Some(t);
    }
    if let Ok(t) = std::env::var("AGENT_MEMORY_BEARER_TOKEN")
        && !t.trim().is_empty()
    {
        return Some(t);
    }
    if let Some(t) = cfg_token.filter(|t| !t.trim().is_empty()) {
        return Some(t);
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    home.map(|h| h.join(".hermes").join("amem-bearer"))
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn state_dir(arg: Option<PathBuf>) -> PathBuf {
    arg.or_else(|| std::env::var_os("AMEM_STATE_DIR").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state/amem")))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn log_line(dir: &Path, line: &str) {
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join("code-refresh.log");
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(f, "{line}");
    }
}

pub async fn run(args: Args) -> i32 {
    let cfg_path = crate::config_file::resolve_config_path(args.config.as_deref());
    let cfg = match cfg_path.as_deref() {
        Some(p) => match crate::config_file::load_config(p) {
            Ok(c) => Some(c),
            Err(e) => {
                eprintln!("ERROR: config {}: {e}", p.display());
                return 2;
            }
        },
        None => None,
    };
    let registry: Vec<crate::config_file::CodeRepo> = cfg
        .as_ref()
        .map(|c| c.code.repos.clone())
        .unwrap_or_default();
    let token = resolve_token(
        args.token.clone(),
        cfg.as_ref().and_then(|c| c.auth.bearer_token.clone()),
    );
    let targets = match resolve_targets(&args.paths, args.repo.as_deref(), &registry) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("ERROR: {e}");
            return 2;
        }
    };
    let dir = state_dir(args.state_dir.clone());
    let url = args.url.trim_end_matches('/').to_string();
    let mut failed = 0usize;
    for t in &targets {
        if !t.path.is_dir() {
            eprintln!(
                "ERROR: repo {} path is not a directory: {}",
                t.name,
                t.path.display()
            );
            log_line(
                &dir,
                &format!(
                    "repo={} path={} rc=2 not-a-directory",
                    t.name,
                    t.path.display()
                ),
            );
            failed += 1;
            continue;
        }
        let started = Instant::now();
        let code = code_cli_run(&t.path, &t.name, &url, token.as_deref());
        let ms = started.elapsed().as_millis();
        println!(
            "repo\t{}\tpath={}\trc={}\telapsed_ms={ms}",
            t.name,
            t.path.display(),
            code
        );
        log_line(
            &dir,
            &format!(
                "repo={} path={} rc={} elapsed_ms={ms}",
                t.name,
                t.path.display(),
                code
            ),
        );
        if code != 0 {
            failed += 1;
        }
    }
    if failed > 0 { 1 } else { 0 }
}

/// The remote incremental index of one repo (same code path as `amem index --base-url …`).
fn code_cli_run(path: &Path, repo: &str, base_url: &str, token: Option<&str>) -> i32 {
    crate::code_cli::run(&IndexArgs {
        path,
        json: false,
        repo: Some(repo),
        data_dir: None,
        base_url: Some(base_url),
        token,
        purge: false,
        excludes: &[],
    })
}

#[cfg(test)]
#[path = "code_refresh_tests.rs"]
mod tests;
