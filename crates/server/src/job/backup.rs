//! `amem job backup` — store snapshots with a manifest, retention and restore verification.
//!
//! Port of `deploy/cron/amem-backup.sh`: a generation directory under the backup root holding
//! `agent-memory.redb`, `fulltext/` and `llm-config.json` (0600), a `MANIFEST.sha256` with
//! checksums and the live item count/build id read from /v1/health, daily retention (7) and
//! weekly retention (4, Sunday generations `amem-weekly-<ts>`), `--list`, `--verify`,
//! `--verify-only <generation>` (restore into a scratch dir, serve on a spare loopback port,
//! compare live_items with the manifest). Exit codes: 0 ok · 1 data dir/store missing ·
//! 2 backup failed · 3 verification failed.

use crate::job::backup_io::{
    FileCopier, SpaceProbe, StdSparseCopier, UnixStatvfsProbe, copy_dir, dir_size, human_size,
    manifest_value, set_mode, sha256_file, space_guard,
};
use crate::job::backup_snapshot::{CODE_FILE, HttpSnapshotSource, SnapshotSource, export_both};
use agent_memory_core::store::table_digest::RedbTableDigester;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

pub struct Args {
    pub data_dir: Option<PathBuf>,
    pub backup_root: Option<PathBuf>,
    pub list: bool,
    pub verify: bool,
    pub verify_only: Option<String>,
    pub url: String,
    pub token: Option<String>,
}

/// The three traits `run` injects (real implementations in `run`, fakes in tests).
pub struct Deps<'a> {
    pub space: &'a dyn SpaceProbe,
    pub copier: &'a dyn FileCopier,
    pub digester: &'a dyn agent_memory_core::store::table_digest::TableDigester,
    /// spec-47: where the generation's agent-memory.redb comes from (service export).
    pub snapshot: &'a dyn SnapshotSource,
}

pub async fn run(args: Args) -> i32 {
    let space = UnixStatvfsProbe;
    let copier = StdSparseCopier::default();
    let digester = RedbTableDigester;
    let token = crate::job::consolidate::resolve_token(args.token.as_deref());
    let snapshot = HttpSnapshotSource {
        url: args.url.clone(),
        token,
    };
    run_with(
        args,
        &Deps {
            space: &space,
            copier: &copier,
            digester: &digester,
            snapshot: &snapshot,
        },
    )
    .await
}

fn now_ts() -> String {
    chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string()
}

fn now_utc() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
}

fn env_str2(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn log_to(log: &Option<PathBuf>, msg: &str) {
    let line = format!("{} {msg}", now_utc());
    if let Some(path) = log {
        use std::io::Write;
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(f, "{line}");
        }
    }
    eprintln!("{line}");
}

async fn health_fields(url: &str, token: Option<&str>) -> (String, String) {
    let base = url.trim_end_matches('/').to_string();
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let mut req = client.get(format!("{base}/v1/health"));
    if let Some(t) = token {
        req = req.header("Authorization", format!("Bearer {t}"));
    }
    match req.send().await {
        Ok(r) => {
            let v: serde_json::Value = r.json().await.unwrap_or(serde_json::Value::Null);
            let items = v
                .pointer("/store/live_items")
                .map(|x| x.to_string())
                .unwrap_or_else(|| "unknown".into());
            let build = v
                .pointer("/build/build_id")
                .and_then(|x| x.as_str())
                .unwrap_or("unknown")
                .to_string();
            (items, build)
        }
        Err(_) => ("unknown".into(), "unknown".into()),
    }
}

/// Retention: keep the newest `keep_daily` non-weekly generations (`amem-2*`) and the newest
/// `keep_weekly` weekly ones (`amem-weekly-*`). Returns the names removed.
pub fn prune_generations(root: &Path, keep_daily: usize, keep_weekly: usize) -> Vec<String> {
    let mut removed = Vec::new();
    let Ok(rd) = std::fs::read_dir(root) else {
        return removed;
    };
    let mut daily: Vec<String> = Vec::new();
    let mut weekly: Vec<String> = Vec::new();
    for e in rd.flatten() {
        if !e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with("amem-weekly-") {
            weekly.push(name);
        } else if name.starts_with("amem-2") {
            daily.push(name);
        }
    }
    daily.sort_by(|a, b| b.cmp(a));
    weekly.sort_by(|a, b| b.cmp(a));
    for (list, keep) in [(daily, keep_daily), (weekly, keep_weekly)] {
        for name in list.into_iter().skip(keep) {
            if std::fs::remove_dir_all(root.join(&name)).is_ok() {
                removed.push(name);
            }
        }
    }
    removed
}

pub async fn run_with(args: Args, deps: &Deps<'_>) -> i32 {
    let data_dir = args
        .data_dir
        .or_else(|| env_str2("AMEM_DATA_DIR").map(PathBuf::from))
        .unwrap_or_else(|| home().join(".local/share/amem/data/rest"));
    let root = args
        .backup_root
        .or_else(|| env_str2("AMEM_BACKUP_ROOT").map(PathBuf::from))
        .unwrap_or_else(|| home().join(".local/share/amem/backups"));
    let log = env_str2("AMEM_BACKUP_LOG").map(PathBuf::from);
    let keep_daily = env_str2("AMEM_BACKUP_KEEP_DAILY")
        .and_then(|v| v.parse().ok())
        .unwrap_or(7usize);
    let keep_weekly = env_str2("AMEM_BACKUP_KEEP_WEEKLY")
        .and_then(|v| v.parse().ok())
        .unwrap_or(4usize);
    let spare_port = env_str2("AMEM_BACKUP_SPARE_PORT")
        .and_then(|v| v.parse().ok())
        .unwrap_or(7443u16);
    let token = crate::job::consolidate::resolve_token(args.token.as_deref());

    if args.list {
        if !root.is_dir() {
            println!("no backups at {}", root.display());
            return 0;
        }
        println!("{:<34} {:>10}  ITEMS", "GENERATION", "SIZE");
        let mut gens: Vec<PathBuf> = std::fs::read_dir(&root)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect()
            })
            .unwrap_or_default();
        gens.sort();
        for d in gens {
            let name = d
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let items = manifest_value(&d.join("MANIFEST.sha256"), "live_items")
                .unwrap_or_else(|| "?".into());
            println!("{:<34} {:>10}  {}", name, human_size(dir_size(&d)), items);
        }
        return 0;
    }

    if let Some(generation) = &args.verify_only {
        return verify_generation(
            &root,
            generation,
            spare_port,
            &args.url,
            token.as_deref(),
            &log,
            deps,
        )
        .await;
    }

    // Snapshot.
    if !data_dir.is_dir() || !data_dir.join("agent-memory.redb").is_file() {
        log_to(
            &log,
            &format!("ERROR: data dir or store missing: {}", data_dir.display()),
        );
        return 1;
    }
    let ts = now_ts();
    let is_sunday = chrono::Utc::now().format("%u").to_string() == "7";
    let generation = if is_sunday {
        format!("amem-weekly-{ts}")
    } else {
        format!("amem-{ts}")
    };
    // spec-41 (DEF-058): refuse before creating a generation when free space after the copy
    // would fall below max(3x allocated, 10% of the volume). SpaceProbe/FileCopier are traits.
    let store = data_dir.join("agent-memory.redb");
    let allocated = crate::job::backup_io::allocated_bytes(&store);
    // Probe the filesystem the generation will really land on (canonicalise resolves symlinks).
    let probe_dir = std::fs::canonicalize(&root)
        .or_else(|_| std::fs::canonicalize(root.parent().unwrap_or(&root)))
        .unwrap_or_else(|_| root.clone());
    let (free_before, total) = match deps.space.free_and_total(&probe_dir) {
        Ok(v) => v,
        Err(e) => {
            log_to(&log, &format!("ERROR: cannot read free space: {e}"));
            return 2;
        }
    };
    if let Err(reason) = space_guard(free_before, total, allocated) {
        log_to(&log, &reason);
        eprintln!("{reason}");
        return 2;
    }
    let dest = root.join(&generation);
    if std::fs::create_dir_all(&dest).is_err() {
        log_to(&log, &format!("ERROR: cannot create {}", dest.display()));
        return 2;
    }
    set_mode(&root, 0o700);
    set_mode(&dest, 0o700);
    // spec-47 (DEF-058): the store file comes from a consistent online export (one read
    // transaction inside the service), never from copying the live file while it is written.
    // spec-51: both stores (main + code.redb) come from consistent online exports and are digested.
    let (snapshot_info, digests, code_digests) =
        match export_both(deps.snapshot, deps.digester, &dest) {
            Ok(v) => v,
            Err(e) => {
                log_to(
                    &log,
                    &format!("ERROR: consistent snapshot export failed: {e}"),
                );
                return 2;
            }
        };
    let _ = &deps.copier; // kept in Deps for the trait seam; backup no longer raw-copies the store
    if data_dir.join("fulltext").is_dir()
        && copy_dir(&data_dir.join("fulltext"), &dest.join("fulltext")).is_err()
    {
        log_to(&log, "ERROR: copy of fulltext failed");
        return 2;
    }
    if data_dir.join("llm-config.json").is_file() {
        if std::fs::copy(
            data_dir.join("llm-config.json"),
            dest.join("llm-config.json"),
        )
        .is_err()
        {
            log_to(&log, "ERROR: copy of llm-config failed");
            return 2;
        }
        set_mode(&dest.join("llm-config.json"), 0o600);
    }
    let (_health_items, build_id) = health_fields(&args.url, token.as_deref()).await;
    // The snapshot's own items count is the manifest's live_items: it is the count INSIDE the
    // exported file, so verify compares like with like even when the service keeps writing.
    let items = snapshot_info.items_rows.to_string();
    let export_bytes = snapshot_info.dst_bytes;
    // DEF-054: record the redb file size so a generation's growth is visible without du.
    let redb_bytes = std::fs::metadata(data_dir.join("agent-memory.redb"))
        .map(|m| m.len())
        .unwrap_or(0);
    let mut manifest = String::new();
    manifest.push_str("# amem backup manifest\n");
    manifest.push_str(&format!("generation={generation}\n"));
    manifest.push_str(&format!("taken_at_utc={ts}\n"));
    manifest.push_str(&format!("live_items={items}\n"));
    manifest.push_str(&format!("redb_bytes={redb_bytes}\n"));
    manifest.push_str(&format!("redb_allocated_bytes={allocated}\n"));
    manifest.push_str(&format!("redb_copy_written_bytes={export_bytes}\n"));
    manifest.push_str("snapshot=service-export\ncode_snapshot=service-export\n");
    for line in crate::job::backup_io::digest_lines(&digests) {
        manifest.push_str(&line);
        manifest.push('\n');
    }
    for line in crate::job::backup_io::code_digest_lines(&code_digests) {
        manifest.push_str(&line);
        manifest.push('\n');
    }
    manifest.push_str(&format!("build_id={build_id}\n"));
    manifest.push_str(&format!("source_data_dir={}\n", data_dir.display()));
    manifest.push_str("# NOT included: concept graph (derived), models/ (re-downloadable).\n");
    manifest.push_str(
        "# restore: copy agent-memory.redb + fulltext/ + llm-config.json back into a data dir.\n",
    );
    manifest.push_str("# --- checksums ---\n");
    let mut files: Vec<PathBuf> =
        vec![PathBuf::from("agent-memory.redb"), PathBuf::from(CODE_FILE)];
    if dest.join("llm-config.json").is_file() {
        files.push(PathBuf::from("llm-config.json"));
    }
    if dest.join("fulltext").is_dir() {
        let mut stack = vec![dest.join("fulltext")];
        while let Some(d) = stack.pop() {
            if let Ok(rd) = std::fs::read_dir(&d) {
                for e in rd.flatten() {
                    if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                        stack.push(e.path());
                    } else {
                        files.push(e.path());
                    }
                }
            }
        }
    }
    files.sort();
    let mut rel_sorted: Vec<PathBuf> = Vec::new();
    for f in &files {
        if f.is_absolute() {
            if let Ok(rel) = f.strip_prefix(&dest) {
                rel_sorted.push(rel.to_path_buf());
            }
        } else {
            rel_sorted.push(f.clone());
        }
    }
    let mut failed_checksum = false;
    for rel in &rel_sorted {
        match sha256_file(&dest.join(rel)) {
            Ok(h) => manifest.push_str(&format!("{h}  {}\n", rel.display())),
            Err(e) => {
                log_to(
                    &log,
                    &format!("ERROR: checksum failed for {}: {e}", rel.display()),
                );
                failed_checksum = true;
            }
        }
    }
    if std::fs::write(dest.join("MANIFEST.sha256"), manifest.as_bytes()).is_err() || failed_checksum
    {
        log_to(&log, "ERROR: manifest write failed");
        return 2;
    }
    // Checksum re-read (same check as `sha256sum -c --quiet`).
    let mut verified = true;
    for rel in &rel_sorted {
        let expect = manifest
            .lines()
            .find(|l| l.ends_with(&format!("  {}", rel.display())))
            .and_then(|l| l.split_whitespace().next())
            .unwrap_or("");
        if sha256_file(&dest.join(rel)).ok().as_deref() != Some(expect) {
            verified = false;
        }
    }
    if !verified {
        log_to(
            &log,
            &format!("WARNING: checksum re-read did not validate for {generation}"),
        );
    }
    let size = human_size(dir_size(&dest));
    log_to(
        &log,
        &format!("backup ok: {generation} ({size}, items={items}, build={build_id})"),
    );

    for name in prune_generations(&root, keep_daily, keep_weekly) {
        log_to(&log, &format!("pruned {name}"));
    }
    if args.verify {
        return verify_generation(
            &root,
            &generation,
            spare_port,
            &args.url,
            token.as_deref(),
            &log,
            deps,
        )
        .await;
    }
    0
}

include!("backup_parts/verify.rs");

#[cfg(test)]
#[path = "backup_tests.rs"]
mod tests;
