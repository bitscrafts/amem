//! `amem index <path>` (spec-33 / NEED-006) — index a codebase into amem's graph tables.
//!
//! Two modes, one meaning:
//!
//! - **local** (`--data-dir <ABS>`): the store and the files are in one process (tests, a laptop with a copy).
//! - **remote** (`--base-url http://host:7420`, F4): the service runs on a host that cannot read the repo, so
//!   this command walks and parses HERE and sends only the changed files' facts to
//!   `POST /v1/code/:repo/facts`; the server builds the graph delta and reloads its snapshot.
//!
//! A subcommand of the product binary, in Rust, with no node/python runtime. Output is the project's
//! convention — tab-separated `key<TAB>value` lines, one fact per line — or one JSON object with `--json`.

use std::path::Path;

use agent_memory_core::code_index::{self, IndexReport};
use agent_memory_core::store::RedbStore;
use agent_memory_core::store::code_graph::{CodeGraphStore, rebuild_mentions_split};
use agent_memory_core::store::code_migration::migrate_code_rows;
use agent_memory_core::store::code_store::CodeRedbStore;

/// Index `path` into the store at `data_dir` (local) or into the service at `base_url` (remote).
/// Returns the process exit code: 0 indexed, 2 bad usage or a failed call.
/// Everything `amem index` needs from the CLI, grouped to keep the entry point one argument.
pub struct IndexArgs<'a> {
    pub path: &'a Path,
    pub json: bool,
    pub repo: Option<&'a str>,
    pub data_dir: Option<&'a Path>,
    pub base_url: Option<&'a str>,
    pub token: Option<&'a str>,
    pub purge: bool,
    pub excludes: &'a [String],
}

pub fn run(args: &IndexArgs<'_>) -> i32 {
    let IndexArgs {
        path,
        json,
        repo,
        data_dir,
        base_url,
        token,
        purge,
        excludes,
    } = *args;
    if !path.is_dir() {
        eprintln!(
            "FATAL: {} is not a directory — `amem index` takes the root of the codebase to index",
            path.display()
        );
        return 2;
    }
    let root = match path.canonicalize() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("FATAL: cannot resolve {}: {e}", path.display());
            return 2;
        }
    };
    let repo_name = match repo {
        Some(r) => r.to_string(),
        None => match root.file_name().and_then(|n| n.to_str()) {
            Some(n) => n.to_string(),
            None => {
                eprintln!(
                    "FATAL: cannot derive a repo name from {}; pass --repo",
                    root.display()
                );
                return 2;
            }
        },
    };

    if let Some(base) = base_url {
        return run_remote(&root, &repo_name, base, token, json, purge, excludes);
    }

    let Some(data_dir) = data_dir else {
        eprintln!(
            "FATAL: pass --data-dir <ABS> for a local index, or --base-url http://host:7420 for the running service"
        );
        return 2;
    };
    if !data_dir.is_absolute() {
        eprintln!(
            "FATAL: --data-dir must be an ABSOLUTE path, got {data_dir:?}. A relative path resolves against the \
             current directory and can silently open the wrong store."
        );
        return 2;
    }
    let store = match RedbStore::open(data_dir) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("FATAL: cannot open the store at {data_dir:?}: {e}");
            return 2;
        }
    };
    // spec-51: code rows live in code.redb; migrate a legacy single-store layout first.
    let code = match CodeRedbStore::open(data_dir) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("FATAL: cannot open code.redb in {data_dir:?}: {e}");
            return 2;
        }
    };
    if let Err(e) = migrate_code_rows(&store, &code) {
        eprintln!("FATAL: code rows migration failed: {e}");
        return 2;
    }
    if purge {
        match code.purge_code_repo(&repo_name) {
            Ok(n) => eprintln!("purged: {n} stored code row(s) of `{repo_name}` removed (repair)"),
            Err(e) => {
                eprintln!("FATAL: purge failed: {e}");
                return 2;
            }
        }
    }
    let walk = code_index::WalkOptions {
        excludes: excludes.to_vec(),
        ..Default::default()
    };
    match code_index::index_repo_with(&code, &root, &repo_name, &walk) {
        Ok(report) => {
            // The local path has no memory layer: rebuild the mentions bridge here, or a local index would
            // leave the bridge pointing at symbols it just removed (re-review item 6).
            if let Err(e) = rebuild_mentions_split(&store, &code) {
                eprintln!("WARNING: mentions bridge not rebuilt: {e}");
            }
            print_report(&report, json);
            0
        }
        Err(e) => {
            eprintln!("FATAL: index failed: {e}");
            2
        }
    }
}

fn print_report(report: &IndexReport, json: bool) {
    if json {
        match serde_json::to_string(report) {
            Ok(s) => println!("{s}"),
            Err(e) => eprintln!("FATAL: cannot render the report: {e}"),
        }
    } else {
        print!("{}", code_index::render_report(report));
    }
}

/// Group item indices into batches bounded by serialized bytes and item count (DEF-050: the
/// first index of a large repo exceeded the server's 64 MiB body limit in one POST). An item larger
/// than `max_bytes` still forms a batch of its own (progress beats a silent drop). Empty input ->
/// no batches, so the no-change path keeps its single empty POST.
/// Max request size the client sends per POST: 4 MiB of JSON (the server allows 64 MiB; batches
/// stay far below it so a proxy/limit change does not bite), max 100 files per batch.
pub const DEFAULT_BATCH_BYTES: usize = 4 * 1024 * 1024;
pub const DEFAULT_BATCH_FILES: usize = 100;

pub fn batch_indices(item_bytes: &[usize], max_bytes: usize, max_files: usize) -> Vec<Vec<usize>> {
    let mut batches: Vec<Vec<usize>> = Vec::new();
    let mut cur: Vec<usize> = Vec::new();
    let mut cur_bytes = 0usize;
    for (i, &n) in item_bytes.iter().enumerate() {
        let would = cur_bytes + n;
        if !cur.is_empty() && (would > max_bytes || cur.len() >= max_files) {
            batches.push(std::mem::take(&mut cur));
            cur_bytes = 0;
        }
        cur.push(i);
        cur_bytes += n;
    }
    if !cur.is_empty() {
        batches.push(cur);
    }
    batches
}

/// The remote path (F4): ask the server what it has, parse only what changed, send the facts.
fn run_remote(
    root: &Path,
    repo: &str,
    base_url: &str,
    token: Option<&str>,
    json: bool,
    purge: bool,
    excludes: &[String],
) -> i32 {
    let base = base_url.trim_end_matches('/').to_string();
    // `main` is a multi-thread tokio runtime, so a blocking call must step aside for the workers — AND the
    // current-thread runtime must be built and dropped INSIDE `block_in_place`: dropping a runtime in an async
    // context panics ("Cannot drop a runtime in a context where blocking is not allowed", measured 2026-12-15).
    tokio::task::block_in_place(|| {
        let rt = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(e) => {
                eprintln!("FATAL: cannot start a runtime for the HTTP calls: {e}");
                return 2;
            }
        };
        rt.block_on(async move {
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(120))
                .build()
                .expect("reqwest client");
            let auth = |mut rb: reqwest::RequestBuilder| -> reqwest::RequestBuilder {
                if let Some(t) = token {
                    rb = rb.bearer_auth(t);
                }
                rb
            };

            if purge {
                let purl = format!("{base}/v1/code/{repo}");
                match auth(client.delete(&purl)).send().await {
                    Ok(r) if r.status().is_success() => {
                        eprintln!("purged: every stored code row of `{repo}` was removed (repair)");
                    }
                    Ok(r) => {
                        let code = r.status().as_u16();
                        let body = r.text().await.unwrap_or_default();
                        eprintln!("FATAL: DELETE {purl} -> {code}: {body}");
                        return 2;
                    }
                    Err(e) => {
                        eprintln!("FATAL: DELETE {purl} failed: {e}");
                        return 2;
                    }
                }
            }
            let url = format!("{base}/v1/code/{repo}/files");
            let resp = match auth(client.get(&url)).send().await {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("FATAL: GET {url} failed: {e}");
                    return 2;
                }
            };
            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                eprintln!("FATAL: GET {url} -> {status}: {body}");
                return 2;
            }
            #[derive(serde::Deserialize)]
            struct FilesResponse {
                #[serde(default)]
                extractor_version: u32,
                files: std::collections::BTreeMap<String, String>,
            }
            let known = match resp.json::<FilesResponse>().await {
                Ok(f) if f.extractor_version == code_index::EXTRACTOR_VERSION => f.files,
                Ok(_) => {
                    // the server's facts came from an older extractor: reparse everything (DEF-022)
                    eprintln!(
                        "extractor version differs from the server's: reparsing all files (DEF-022)"
                    );
                    std::collections::BTreeMap::new()
                }
                Err(e) => {
                    eprintln!("FATAL: GET {url} returned unreadable JSON: {e}");
                    return 2;
                }
            };

            let walk = code_index::WalkOptions {
                excludes: excludes.to_vec(),
                ..Default::default()
            };
            let (updates, deleted) = match code_index::collect_updates_with(root, &known, &walk) {
                Ok(u) => u,
                Err(e) => {
                    eprintln!("FATAL: cannot scan {}: {e}", root.display());
                    return 2;
                }
            };
            if updates.is_empty() && deleted.is_empty() {
                eprintln!("nothing changed: {repo} is already at this tree (0 parsed, 0 sent)");
            }
            // O5: the client's tree digest — the server's `known` map with this run's updates and
            // deletions applied, hashed over the sorted (path, sha256, extractor) list.
            let mut tree = known.clone();
            for up in &updates {
                tree.insert(up.path.clone(), up.sha256.clone());
            }
            for d in &deleted {
                tree.remove(d);
            }
            let digest = code_index::tree_digest(&tree, code_index::EXTRACTOR_VERSION);
            let url = format!("{base}/v1/code/{repo}/facts");
            // DEF-050: send updates in bounded batches (bytes + file count); deletions travel in
            // the first batch, the tree digest in the last. The printed report is the last
            // response's repo state with the per-pass counters (parsed/reparsed/rows_written/
            // rows_deleted/ms) summed across batches.
            let item_bytes: Vec<usize> = updates
                .iter()
                .map(|u| serde_json::to_string(u).map(|s| s.len() + 1).unwrap_or(0))
                .collect();
            let batches = batch_indices(&item_bytes, DEFAULT_BATCH_BYTES, DEFAULT_BATCH_FILES);
            if batches.is_empty() && deleted.is_empty() {
                let body = serde_json::json!({ "updates": [], "deleted": [], "digest": digest });
                return post_facts(&client, &auth, &url, body, json).await;
            }
            let mut combined: Option<IndexReport> = None;
            let mut total_parsed = 0usize;
            let mut total_reparsed = 0usize;
            let mut total_rows_written = 0usize;
            let mut total_rows_deleted = 0usize;
            let mut total_parse_ms = 0u128;
            let mut total_write_ms = 0u128;
            for (bi, idxs) in batches.iter().enumerate() {
                let last = bi + 1 == batches.len();
                let batch: Vec<code_index::FileFactsUpdate> =
                    idxs.iter().map(|&i| updates[i].clone()).collect();
                let body = serde_json::json!({
                    "updates": batch,
                    "deleted": if bi == 0 { deleted.clone() } else { Vec::<String>::new() },
                    "digest": if last { digest.clone() } else { String::new() },
                });
                match post_facts_report(&client, &auth, &url, body).await {
                    Ok(Some(report)) => {
                        total_parsed += report.parsed;
                        total_reparsed += report.reparsed;
                        total_rows_written += report.rows_written;
                        total_rows_deleted += report.rows_deleted;
                        total_parse_ms += report.parse_ms;
                        total_write_ms += report.write_ms;
                        combined = Some(report);
                    }
                    Ok(None) => return 2,
                    Err(_) => return 2,
                }
            }
            match combined {
                Some(mut report) => {
                    report.parsed = total_parsed;
                    report.reparsed = total_reparsed;
                    report.rows_written = total_rows_written;
                    report.rows_deleted = total_rows_deleted;
                    report.parse_ms = total_parse_ms;
                    report.write_ms = total_write_ms;
                    print_report(&report, json);
                    0
                }
                None => {
                    let body =
                        serde_json::json!({ "updates": [], "deleted": deleted, "digest": digest });
                    post_facts(&client, &auth, &url, body, json).await
                }
            }
        })
    })
}

/// One POST to `/v1/code/:repo/facts`; prints the report, returns the exit code.
async fn post_facts(
    client: &reqwest::Client,
    auth: &impl Fn(reqwest::RequestBuilder) -> reqwest::RequestBuilder,
    url: &str,
    body: serde_json::Value,
    json: bool,
) -> i32 {
    match post_facts_report(client, auth, url, body).await {
        Ok(Some(report)) => {
            print_report(&report, json);
            0
        }
        _ => 2,
    }
}

/// POST one batch; `Ok(None)` on a refused/unreadable response (the error is printed).
async fn post_facts_report(
    client: &reqwest::Client,
    auth: &impl Fn(reqwest::RequestBuilder) -> reqwest::RequestBuilder,
    url: &str,
    body: serde_json::Value,
) -> Result<Option<IndexReport>, ()> {
    let resp = match auth(client.post(url).json(&body)).send().await {
        Ok(r) => r,
        Err(e) => {
            eprintln!("FATAL: POST {url} failed: {e}");
            return Err(());
        }
    };
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        eprintln!("FATAL: POST {url} -> {status}: {text}");
        return Err(());
    }
    match resp.json::<IndexReport>().await {
        Ok(report) => Ok(Some(report)),
        Err(e) => {
            eprintln!("FATAL: POST {url} returned unreadable JSON: {e}");
            Ok(None)
        }
    }
}

#[cfg(test)]
#[path = "code_cli_tests.rs"]
mod tests;
