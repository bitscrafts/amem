//! NEED-003 (minimal) — the maintenance runner's first job: drain pending KNOWLEDGE items through
//! entity extraction and fold the result into the stored graph incrementally.
//!
//! What the minimal runner consists of (operator decision Q2, 2026-12-16):
//! - a **lease** (`<data_dir>/maintenance.lock`, exclusive create; a stale one older than
//!   `LEASE_TTL_SECS` is taken over) so two runs never race on the same store;
//! - an **idle gate**: the store must not have been written for `idle_secs` (the redb file's mtime is
//!   the last-write stamp) — maintenance runs in the quiet window, not while the service is busy;
//! - **pending KNOWLEDGE items only** (DEF-004: keys under `workspace/activity/` are telemetry and are
//!   never extracted);
//! - a **resumable cache** (`entity-extraction-cache.jsonl`, the format `entity_graph_io` already reads),
//!   so an interrupted drain resumes and a successful item is never paid for twice;
//! - the incremental **merge**: `GraphBuilder::from_graph` seeds the builder with the stored graph and
//!   the new items fold onto it (parity with a full rebuild is tested in `entity_graph.rs`).
//!
//! The extraction call itself is the same one `examples/entity_extract_corpus.rs` used (ollama-cloud
//! chat completions, key from `AGENT_MEMORY_LLM_API_KEY` or `llm-config.json`), moved here so the
//! binary can run it.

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

/// Keep only the corpus graph: drop `CODE_*` entities and the code/`mentions` relations (they belong to
/// the code index and are owned by its own delta writer). Used by `import_graph` so a drained copy's
/// corpus graph can be written into the live store without touching the live code graph.
fn corpus_only(
    entities: &[crate::entity_graph::EntityRecord],
    relations: &[crate::entity_graph::RelationRecord],
) -> (
    Vec<crate::entity_graph::EntityRecord>,
    Vec<crate::entity_graph::RelationRecord>,
) {
    use crate::entity_graph::{
        RELATION_KIND_CALLS, RELATION_KIND_CASE_OF, RELATION_KIND_CONTAINS, RELATION_KIND_IMPORTS,
        RELATION_KIND_MENTIONS,
    };
    let ents: Vec<_> = entities
        .iter()
        .filter(|e| !e.entity_type.starts_with("CODE_"))
        .cloned()
        .collect();
    let rels: Vec<_> = relations
        .iter()
        .filter(|r| {
            !matches!(
                r.kind.as_str(),
                RELATION_KIND_CALLS
                    | RELATION_KIND_CASE_OF
                    | RELATION_KIND_CONTAINS
                    | RELATION_KIND_IMPORTS
                    | RELATION_KIND_MENTIONS
            )
        })
        .cloned()
        .collect();
    (ents, rels)
}

/// Write the CORPUS entity graph of store `from_dir` into the store `to_dir` (NEED-003 / the full
/// drain): read the drained copy's graph, keep corpus rows only, and replace the corpus side of the
/// target (DEF-024: code rows and the `mentions` bridge are kept/rebuilt by `replace_entity_graph`).
/// The target must not be open by the service (single-writer redb): the caller stops it first.
pub fn import_graph(from_dir: &Path, to_dir: &Path) -> Result<crate::entity_graph_io::GraphCounts> {
    let source = RedbStore::open(from_dir)?;
    let (entities, relations) = source.dump_entity_graph()?;
    drop(source);
    let (ents, rels) = corpus_only(&entities, &relations);
    let target = RedbStore::open(to_dir)?;
    target.replace_entity_graph(&ents, &rels)
}

/// The drain: lease → idle gate → pending KNOWLEDGE items → extraction (resumable cache) → incremental
/// merge into the stored graph. `limit == 0` means every pending item.
pub async fn drain(
    data_dir: &Path,
    cache: &Path,
    limit: usize,
    idle_secs: u64,
    concurrency: usize,
) -> Result<DrainReport> {
    let lease_path = data_dir.join("maintenance.lock");
    let lease = Lease::acquire(&lease_path)?;
    let _heartbeat = lease.start_heartbeat();
    let _lease = lease;
    let db_path = data_dir.join("agent-memory.redb");
    if let Some(age) = age_secs(&db_path)
        && age < idle_secs
    {
        return Err(Error::InvalidConfig(format!(
            "not idle: store written {age}s ago (idle gate {idle_secs}s)"
        )));
    }
    let mut cfg = LlmConfig::load_from_dir(data_dir)?.ok_or_else(|| {
        Error::InvalidConfig(format!(
            "no llm-config.json in {} — the dren needs an LLM (NEED-003)",
            data_dir.display()
        ))
    })?;
    cfg.max_concurrent = concurrency.max(1);
    if !cfg.has_api_key() {
        return Err(Error::InvalidConfig(format!(
            "no LLM API key: set {} or put one in llm-config.json",
            LlmConfig::API_KEY_ENV
        )));
    }
    let client = Arc::new(OllamaClient::new(cfg)?);
    let prompt_builder = Arc::new(PromptBuilder::new(
        EXTRACTION_ENTITY_TYPES
            .iter()
            .map(|s| s.to_string())
            .collect(),
    ));

    let store = RedbStore::open(data_dir)?;
    // Done = extracted ok in the cache OR already covered by an entity of the stored graph: an item
    // the graph already covers was paid for once and must not be paid for again just because its cache
    // line lives elsewhere (or predates the cache file).
    let mut done = ok_keys(cache);
    if let Ok((ents, _rels)) = store.dump_entity_graph() {
        for e in ents {
            for it in e.items {
                done.insert(it);
            }
        }
    }
    let keys = store.list_all_keys()?;
    let pending_keys = pending_knowledge(&keys, &done, limit);
    let mut report = DrainReport {
        pending: pending_keys.len(),
        ..Default::default()
    };
    if pending_keys.is_empty() {
        return Ok(report);
    }
    let items: Vec<(String, String)> = store
        .get_items_batch(&pending_keys)?
        .into_iter()
        .flatten()
        .map(|i| (i.key, i.content))
        .collect();
    report.processed = items.len();
    let (recs, errors) = extract_items(client, prompt_builder, &items, concurrency, cache).await?;
    report.ok = recs.len();
    report.errors = errors;
    if !recs.is_empty() {
        let (e, r) = merge_into_store(&store, &recs)?;
        report.graph_entities = e;
        report.graph_relations = r;
        report.wrote_graph = true;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "amem-maint-{name}-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&d).expect("tmp");
        d
    }

    #[test]
    fn the_lease_is_exclusive_and_released_on_drop() {
        let d = tmp("lease");
        let path = d.join("maintenance.lock");
        let first = Lease::acquire(&path).expect("first acquire");
        let second = Lease::acquire(&path);
        assert!(
            second.is_err(),
            "a second runner must be refused while the lease is held"
        );
        drop(first);
        let third = Lease::acquire(&path).expect("after drop the lease is free");
        drop(third);
    }

    #[test]
    fn a_stale_lease_is_taken_over() {
        let d = tmp("stale");
        let path = d.join("maintenance.lock");
        std::fs::write(&path, b"pid=1\n").expect("write");
        let f = std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open");
        let old =
            std::time::SystemTime::now() - std::time::Duration::from_secs(LEASE_TTL_SECS + 60);
        f.set_modified(old).expect("set mtime");
        drop(f);
        let lease = Lease::acquire(&path).expect("a stale lease is taken over");
        drop(lease);
    }

    #[test]
    fn pending_knowledge_skips_telemetry_and_cached_keys() {
        let keys: Vec<String> = vec![
            "workspace/activity/ledger/20261216/call_1".into(),
            "workspace/decisions/a".into(),
            "workspace/decisions/b".into(),
            "item/pi".into(),
        ];
        let mut done = std::collections::HashSet::new();
        done.insert("workspace/decisions/a".to_string());
        let p = pending_knowledge(&keys, &done, 10);
        assert_eq!(p, vec!["workspace/decisions/b", "item/pi"]);
        let limited = pending_knowledge(&keys, &done, 1);
        assert_eq!(limited, vec!["workspace/decisions/b"]);
        let none = pending_knowledge(&keys, &done, 0);
        assert_eq!(none.len(), 2, "limit 0 means every pending item");
    }

    #[test]
    fn corpus_only_drops_code_entities_and_code_relations() {
        use crate::entity_graph::{EntityRecord, RelationRecord};
        let ents = vec![
            EntityRecord {
                name: "Pi".into(),
                entity_type: "TOOL".into(),
                ..Default::default()
            },
            EntityRecord {
                name: "orki-ng:crates/orki/src/x.rs".into(),
                entity_type: "CODE_FILE".into(),
                ..Default::default()
            },
        ];
        let rels = vec![
            RelationRecord {
                source: "pi".into(),
                target: "ollama".into(),
                description: "uses".into(),
                kind: "related".into(),
                ..Default::default()
            },
            RelationRecord {
                source: "a".into(),
                target: "b".into(),
                description: "calls".into(),
                kind: "calls".into(),
                ..Default::default()
            },
            RelationRecord {
                source: "a".into(),
                target: "b".into(),
                description: "mentions".into(),
                kind: "mentions".into(),
                ..Default::default()
            },
        ];
        let (e, r) = corpus_only(&ents, &rels);
        assert_eq!(e.len(), 1, "only the corpus entity survives");
        assert_eq!(e[0].name, "Pi");
        assert_eq!(r.len(), 1, "only the related relation survives");
        assert_eq!(r[0].kind, "related");
    }
}
