use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use graphrag_core::entity::prompts::{EntityData, PromptBuilder, RelationshipData};
use serde::Deserialize;

use crate::entity_graph::GraphBuilder;
use crate::entity_graph_io::{
    CacheEntity, CacheRecord, CacheRelation, EXTRACTION_ENTITY_TYPES, EXTRACTION_MAX_CHARS,
    EXTRACTION_SYSTEM_MESSAGE, ok_keys, truncate_for_extraction,
};
use crate::entity_graph_nav::is_telemetry_key;
use crate::error::{Error, Result};
use crate::llm::{LlmConfig, OllamaClient};
use crate::store::RedbStore;

/// A lease older than this is considered abandoned (a crashed run) and is taken over.
pub const LEASE_TTL_SECS: u64 = 3600;

/// Exclusive maintenance lease on a store directory. Released on drop — only if this process still
/// owns it (F08: a run whose lease was taken over after the TTL must not delete the successor's
/// file when it ends).
pub struct Lease {
    path: PathBuf,
    nonce: String,
}

impl Lease {
    /// Rewrites the lease file (updating its mtime) while this process still owns it (F08
    /// heartbeat): a healthy long drain no longer lets the 1 h TTL run out and invite a second
    /// runner. The thread stops when the returned guard is dropped.
    pub fn start_heartbeat(&self) -> Heartbeat {
        let path = self.path.clone();
        let nonce = self.nonce.clone();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_thread = stop.clone();
        let handle = std::thread::spawn(move || {
            // Sleep in 1 s slices so dropping the guard stops the thread promptly, and refresh the
            // lease mtime every LEASE_TTL_SECS/3.
            let period = (LEASE_TTL_SECS / 3).max(1);
            let mut elapsed = 0u64;
            while !stop_thread.load(std::sync::atomic::Ordering::Acquire) {
                std::thread::sleep(std::time::Duration::from_secs(1));
                elapsed += 1;
                if elapsed < period || stop_thread.load(std::sync::atomic::Ordering::Acquire) {
                    continue;
                }
                elapsed = 0;
                if let Ok(existing) = std::fs::read_to_string(&path)
                    && existing.contains(&nonce)
                {
                    let _ = std::fs::write(&path, &existing); // refresh mtime, keep owner info
                }
            }
        });
        Heartbeat {
            stop,
            handle: Some(handle),
        }
    }

    /// Acquire the lease file exclusively. Refuses while a fresh lease exists; takes over a stale one.
    pub fn acquire(path: &Path) -> Result<Self> {
        for attempt in 0..2 {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
            {
                Ok(mut f) => {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    let nonce = format!(
                        "{}-{}",
                        std::process::id(),
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_nanos())
                            .unwrap_or(0)
                    );
                    let _ = writeln!(f, "pid={} since={now} nonce={nonce}", std::process::id());
                    return Ok(Lease {
                        path: path.to_path_buf(),
                        nonce,
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && attempt == 0 => {
                    if lease_age_secs(path).is_some_and(|age| age > LEASE_TTL_SECS) {
                        let _ = std::fs::remove_file(path);
                        continue;
                    }
                    return Err(Error::InvalidConfig(format!(
                        "maintenance lease held: {} (delete it only if no runner is alive)",
                        path.display()
                    )));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    return Err(Error::InvalidConfig(format!(
                        "maintenance lease held: {}",
                        path.display()
                    )));
                }
                Err(source) => {
                    return Err(Error::Io {
                        path: path.to_path_buf(),
                        source,
                    });
                }
            }
        }
        Err(Error::InvalidConfig(format!(
            "maintenance lease could not be acquired: {}",
            path.display()
        )))
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // F08: remove only our own lease (compare the nonce); if another runner took over after the
        // TTL, the file belongs to it now.
        let ours = std::fs::read_to_string(&self.path)
            .map(|s| s.contains(&self.nonce))
            .unwrap_or(false);
        if ours {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Stops the lease heartbeat thread on drop (F08).
pub struct Heartbeat {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Heartbeat {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// F09 (Opus full-codebase review 2026-12-16): `load` and `import` replace store contents in place
/// and took no backup. Copies `agent-memory.redb` to `<data_dir>/../amem-cli-backups/<unix-ts>/`,
/// verifies the copy byte-for-byte (sha256), and returns the backup path. Refuses when the store
/// file is absent (a first-run directory has nothing to lose).
pub fn backup_store_file(data_dir: &Path) -> Result<PathBuf> {
    use sha2::Digest as _;
    let src = data_dir.join("agent-memory.redb");
    if !src.exists() {
        return Ok(PathBuf::new());
    }
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let parent = data_dir
        .parent()
        .ok_or_else(|| Error::InvalidConfig("data_dir has no parent".into()))?;
    let backup_dir = parent.join("amem-cli-backups").join(ts.to_string());
    std::fs::create_dir_all(&backup_dir).map_err(|source| Error::Io {
        path: backup_dir.clone(),
        source,
    })?;
    let dst = backup_dir.join("agent-memory.redb");
    std::fs::copy(&src, &dst).map_err(|source| Error::Io {
        path: dst.clone(),
        source,
    })?;
    let sha = |p: &Path| -> Result<String> {
        use std::io::Read as _;
        let mut f = std::fs::File::open(p).map_err(|source| Error::Io {
            path: p.to_path_buf(),
            source,
        })?;
        let mut h = sha2::Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = f.read(&mut buf).map_err(|source| Error::Io {
                path: p.to_path_buf(),
                source,
            })?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
        }
        let digest = h.finalize();
        Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
    };
    let a = sha(&src)?;
    let b = sha(&dst)?;
    if a != b {
        return Err(Error::InvalidConfig(format!(
            "backup checksum mismatch: {} ({a}) != {} ({b})",
            src.display(),
            dst.display()
        )));
    }
    tracing::info!(backup = %dst.display(), sha256 = %a, "store backup verified before destructive write");
    Ok(dst)
}

/// Seconds since `path` was last modified, or `None` when it does not exist.
pub fn age_secs(path: &Path) -> Option<u64> {
    let m = std::fs::metadata(path).ok()?;
    let modified = m.modified().ok()?;
    modified.elapsed().ok().map(|d| d.as_secs())
}

fn lease_age_secs(path: &Path) -> Option<u64> {
    age_secs(path)
}

/// Pending KNOWLEDGE keys, in store order: telemetry is skipped (DEF-004) and a key already in the
/// cache (extracted ok) is never paid for again.
pub fn pending_knowledge(
    keys: &[String],
    done: &std::collections::HashSet<String>,
    limit: usize,
) -> Vec<String> {
    let mut out: Vec<String> = keys
        .iter()
        .filter(|k| !is_telemetry_key(k) && !done.contains(*k))
        .cloned()
        .collect();
    if limit > 0 && limit < out.len() {
        out.truncate(limit);
    }
    out
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct DrainReport {
    pub pending: usize,
    pub processed: usize,
    pub ok: usize,
    pub errors: usize,
    pub graph_entities: usize,
    pub graph_relations: usize,
    pub wrote_graph: bool,
}

#[derive(Debug, Deserialize)]
struct ParsedOut {
    #[serde(default)]
    entities: Vec<EntityData>,
    #[serde(default)]
    relationships: Vec<RelationshipData>,
}

/// Extract `pending` items concurrently through the configured LLM and return the ok cache records.
async fn extract_items(
    client: Arc<OllamaClient>,
    prompt_builder: Arc<PromptBuilder>,
    pending: &[(String, String)],
    concurrency: usize,
    cache: &Path,
) -> Result<(Vec<CacheRecord>, usize)> {
    let queue: Arc<Mutex<std::collections::VecDeque<(String, String)>>> =
        Arc::new(Mutex::new(pending.iter().cloned().collect()));
    let out = Arc::new(Mutex::new(
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(cache)
            .map_err(|source| Error::Io {
                path: cache.to_path_buf(),
                source,
            })?,
    ));
    let ok_records: Arc<Mutex<Vec<CacheRecord>>> = Arc::new(Mutex::new(Vec::new()));
    let n_err = Arc::new(AtomicUsize::new(0));
    let n_ok = Arc::new(AtomicUsize::new(0));

    let mut handles = Vec::new();
    for _ in 0..concurrency.max(1) {
        let (q, c, b, o, recs, errs, oks) = (
            queue.clone(),
            client.clone(),
            prompt_builder.clone(),
            out.clone(),
            ok_records.clone(),
            n_err.clone(),
            n_ok.clone(),
        );
        handles.push(tokio::spawn(async move {
            loop {
                let item = {
                    let mut g = q.lock().unwrap();
                    match g.pop_front() {
                        Some(i) => i,
                        None => break,
                    }
                };
                let (body, _truncated) = truncate_for_extraction(&item.1, EXTRACTION_MAX_CHARS);
                let prompt = b.build_extraction_prompt(&body);
                let rec = match c.complete_json(EXTRACTION_SYSTEM_MESSAGE, &prompt).await {
                    Ok(Some(v)) => match serde_json::from_value::<ParsedOut>(v) {
                        Ok(p) => {
                            let r = CacheRecord {
                                key: item.0.clone(),
                                entities: p
                                    .entities
                                    .iter()
                                    .map(|e| CacheEntity {
                                        name: e.name.clone(),
                                        entity_type: e.entity_type.clone(),
                                        description: e.description.clone(),
                                    })
                                    .collect(),
                                relationships: p
                                    .relationships
                                    .iter()
                                    .map(|r| CacheRelation {
                                        source: r.source.clone(),
                                        target: r.target.clone(),
                                        description: r.description.clone(),
                                        strength: r.strength,
                                    })
                                    .collect(),
                                error: None,
                            };
                            oks.fetch_add(1, Ordering::Relaxed);
                            r
                        }
                        Err(e) => {
                            errs.fetch_add(1, Ordering::Relaxed);
                            CacheRecord {
                                key: item.0.clone(),
                                error: Some(format!("schema: {e}")),
                                ..Default::default()
                            }
                        }
                    },
                    Ok(None) => {
                        errs.fetch_add(1, Ordering::Relaxed);
                        CacheRecord {
                            key: item.0.clone(),
                            error: Some("no JSON (repair+retry exhausted)".into()),
                            ..Default::default()
                        }
                    }
                    Err(e) => {
                        errs.fetch_add(1, Ordering::Relaxed);
                        CacheRecord {
                            key: item.0.clone(),
                            error: Some(format!("llm: {e}")),
                            ..Default::default()
                        }
                    }
                };
                if let Ok(line) = serde_json::to_string(&rec) {
                    let mut g = o.lock().unwrap();
                    let _ = writeln!(g, "{line}");
                    let _ = g.flush();
                }
                if rec.error.is_none() {
                    recs.lock().unwrap().push(rec);
                }
            }
        }));
    }
    for h in handles {
        let _ = h.await;
    }
    let recs = ok_records.lock().unwrap().clone();
    Ok((recs, n_err.load(Ordering::Relaxed)))
}

/// Fold fresh `CacheRecord`s onto the stored graph and write it back (corpus side only — DEF-024).
fn merge_into_store(store: &RedbStore, recs: &[CacheRecord]) -> Result<(usize, usize)> {
    let (entities, relations) = store.dump_entity_graph()?;
    let mut b = GraphBuilder::from_graph(&entities, &relations);
    for rec in recs {
        if rec.error.is_some() {
            continue;
        }
        let ents: Vec<(String, String, String)> = rec
            .entities
            .iter()
            .map(|e| (e.name.clone(), e.entity_type.clone(), e.description.clone()))
            .collect();
        let rels: Vec<(String, String, String, f64)> = rec
            .relationships
            .iter()
            .map(|r| {
                (
                    r.source.clone(),
                    r.target.clone(),
                    r.description.clone(),
                    r.strength,
                )
            })
            .collect();
        b.add_item(&rec.key, &ents, &rels);
    }
    let (new_e, new_r, _stats) = b.finish();
    store.replace_entity_graph(&new_e, &new_r)?;
    Ok((new_e.len(), new_r.len()))
}
