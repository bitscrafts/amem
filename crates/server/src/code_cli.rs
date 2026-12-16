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

/// Index `path` into the store at `data_dir` (local) or into the service at `base_url` (remote).
/// Returns the process exit code: 0 indexed, 2 bad usage or a failed call.
pub fn run(
    path: &Path,
    json: bool,
    repo: Option<&str>,
    data_dir: Option<&Path>,
    base_url: Option<&str>,
    token: Option<&str>,
    purge: bool,
) -> i32 {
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
        return run_remote(&root, &repo_name, base, token, json, purge);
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
    if purge {
        match store.purge_code_repo(&repo_name) {
            Ok(n) => eprintln!("purged: {n} stored code row(s) of `{repo_name}` removed (repair)"),
            Err(e) => {
                eprintln!("FATAL: purge failed: {e}");
                return 2;
            }
        }
    }
    match code_index::index_repo(&store, &root, &repo_name) {
        Ok(report) => {
            // The local path has no memory layer: rebuild the mentions bridge here, or a local index would
            // leave the bridge pointing at symbols it just removed (re-review item 6).
            if let Err(e) = store.rebuild_mentions() {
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

/// The remote path (F4): ask the server what it has, parse only what changed, send the facts.
fn run_remote(
    root: &Path,
    repo: &str,
    base_url: &str,
    token: Option<&str>,
    json: bool,
    purge: bool,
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

            let (updates, deleted) = match code_index::collect_updates(root, &known) {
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
            let body =
                serde_json::json!({ "updates": updates, "deleted": deleted, "digest": digest });
            let resp = match auth(client.post(&url).json(&body)).send().await {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("FATAL: POST {url} failed: {e}");
                    return 2;
                }
            };
            if !resp.status().is_success() {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                eprintln!("FATAL: POST {url} -> {status}: {text}");
                return 2;
            }
            match resp.json::<IndexReport>().await {
                Ok(report) => {
                    print_report(&report, json);
                    0
                }
                Err(e) => {
                    eprintln!("FATAL: POST {url} returned unreadable JSON: {e}");
                    2
                }
            }
        })
    })
}
