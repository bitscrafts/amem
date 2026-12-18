use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use amem_codeidx::CaseSite;
use serde::{Deserialize, Serialize};

use crate::entity_graph::{
    EntityRecord, RELATION_KIND_CALLS, RELATION_KIND_CASE_OF, RELATION_KIND_CONTAINS,
    RELATION_KIND_IMPORTS, RelationRecord, graph_key,
};
use crate::error::Result;

/// The extractor's surface, re-exported so callers (server routes, CLI, tests) name one crate.
pub use amem_codeidx::{walk_rust, walk_rust_with, FileFacts, WalkOptions, parse_rust, sha256_hex};

/// The version of the extractor the stored facts were produced by (DEF-022, 2026-12-16).
///
/// The facts cache is keyed by the file's sha256; a change to the PARSER does not change a file's bytes, so
/// without this version a parser fix (e.g. visiting match guards) would never reach a file that does not
/// change again. A state whose version differs is treated as changed: the client reparses it and sends it.
pub const EXTRACTOR_VERSION: u32 = 3;

/// The 5-field shape a state had before `extractor` existed (2026-12-15). Used ONLY to read such a state
/// back: bincode is positional, so adding a field made every previously stored state undecodable, and the
/// reader's `if let Ok` silently dropped them - which orphaned every row they owned (2026-12-16).
#[derive(Deserialize)]
struct CodeFileStateV1 {
    sha256: String,
    item_key: String,
    facts: FileFacts,
    entity_keys: Vec<String>,
    relation_ids: Vec<String>,
}

/// Encode a state for `CODE_FILES`: JSON, so that a field added later reads back with `#[serde(default)]`.
pub fn encode_code_file_state(s: &CodeFileState) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(s)?)
}

/// Decode a stored state: JSON (current), or bincode of the current struct, or bincode of the 5-field V1
/// (with `extractor = 0`, which makes the next index reparse the file). An entry that matches NONE of the
/// three is an ERROR, never a silent skip.
pub fn decode_code_file_state(bytes: &[u8]) -> Result<CodeFileState> {
    if let Ok(s) = serde_json::from_slice::<CodeFileState>(bytes) {
        return Ok(s);
    }
    if let Ok(s) = bincode::deserialize::<CodeFileState>(bytes) {
        return Ok(s);
    }
    match bincode::deserialize::<CodeFileStateV1>(bytes) {
        Ok(v1) => Ok(CodeFileState {
            sha256: v1.sha256,
            item_key: v1.item_key,
            facts: v1.facts,
            entity_keys: v1.entity_keys,
            relation_ids: v1.relation_ids,
            extractor: 0,
        }),
        Err(e) => Err(crate::error::Error::Serialization(Box::new(
            bincode::ErrorKind::Custom(format!(
                "CODE_FILES state is neither JSON nor bincode (V1 or current): {e}"
            )),
        ))),
    }
}

/// One indexed file: its content hash, the extractor's facts, and the rows it owns.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CodeFileState {
    pub sha256: String,
    pub item_key: String,
    pub facts: FileFacts,
    pub entity_keys: Vec<String>,
    pub relation_ids: Vec<String>,
    /// Which extractor produced `facts` (0 for a state written before the field existed).
    #[serde(default)]
    pub extractor: u32,
}

/// What one `amem index` run did. Counts are reported, never rounded away.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IndexReport {
    pub repo: String,
    pub files: usize,
    /// Definitions: symbols other than enum variants.
    pub defs: usize,
    pub symbols: usize,
    pub edges: usize,
    /// Edge count per kind (`contains`, `calls`, `imports`, `case_of`).
    pub edge_kinds: BTreeMap<String, usize>,
    /// Symbol count per kind (`fn`, `method`, `struct`, `enum`, `variant`, …) — what a reconciliation
    /// against another indexer is made of (F15).
    pub symbol_kinds: BTreeMap<String, usize>,
    pub parsed: usize,
    pub reused: usize,
    pub reparsed: usize,
    pub unresolved_calls: usize,
    /// Rows written on this pass (entities + relations), and rows removed.
    pub rows_written: usize,
    pub rows_deleted: usize,
    /// Milliseconds spent parsing (syn) — the part incrementality removes.
    pub parse_ms: u128,
    /// Milliseconds spent writing the store rows.
    pub write_ms: u128,
    /// True when nothing changed and the store was not touched at all.
    pub skipped_write: bool,
    /// O6: number of `CodeFileState` rows written on this pass (only changed files are rewritten).
    pub states_written: usize,
    pub ms: u128,
    pub source: String,
}

/// Index `root` into `store` under `repo`'s name — the LOCAL path, where the store and the files are in one
/// process (tests, a laptop, a laptop with a copy of the store).
///
/// On the deployed topology the service lives on a host that cannot read the repositories, so the client
/// ([`collect_updates`]) walks and parses where the files are and the server applies the facts
/// ([`apply_file_facts`]) — both end in the same [`finish_index`], so the two paths cannot drift.
pub fn index_repo(store: &dyn crate::store::code_graph::CodeGraphStore, root: &Path, repo: &str) -> Result<IndexReport> {
    index_repo_with(store, root, repo, &amem_codeidx::WalkOptions::default())
}

/// spec-43: index with an explicit walk configuration (gitignore respected, `--exclude` list).
pub fn index_repo_with(
    store: &dyn crate::store::code_graph::CodeGraphStore,
    root: &Path,
    repo: &str,
    walk: &amem_codeidx::WalkOptions,
) -> Result<IndexReport> {
    let started = std::time::Instant::now();
    let rels = amem_codeidx::walk_rust_with(root, walk).map_err(|e| crate::error::Error::Io {
        path: root.to_path_buf(),
        source: e,
    })?;

    let parse_started = std::time::Instant::now();
    let previous = store.code_files_for_repo(repo)?;
    let mut facts: BTreeMap<String, FileFacts> = BTreeMap::new();
    let mut shas: BTreeMap<String, String> = BTreeMap::new();
    let mut reused = 0usize;
    // Read + hash every file (the I/O), then PARSER the changed ones in parallel (the CPU): measured on
    // demo-repo, reading+hashing 316 files is 51 ms and the syn parse is 303 ms single-threaded.
    let mut to_parse: Vec<(String, String, Vec<u8>)> = Vec::new();
    for rel in &rels {
        let full = root.join(rel);
        let bytes = std::fs::read(&full).map_err(|source| crate::error::Error::Io {
            path: full.clone(),
            source,
        })?;
        let sha = amem_codeidx::sha256_hex(&bytes);
        shas.insert(rel.clone(), sha.clone());
        if let Some(old) = previous.get(rel)
            && old.sha256 == sha
            && old.extractor == EXTRACTOR_VERSION
            && !old.facts.symbols.is_empty()
        {
            facts.insert(rel.clone(), old.facts.clone());
            reused += 1;
            continue;
        }
        to_parse.push((rel.clone(), sha, bytes));
    }
    let parsed = to_parse.len();
    let parsed_facts: Vec<(String, std::result::Result<FileFacts, String>)> = {
        use rayon::prelude::*;
        to_parse
            .par_iter()
            .map(|(rel, _, bytes)| {
                let text = String::from_utf8_lossy(bytes);
                // F07a: an unparseable file keeps its previous facts (it is not stamped empty).
                (
                    rel.clone(),
                    amem_codeidx::try_parse_rust(rel, &text).map_err(|e| e.to_string()),
                )
            })
            .collect()
    };
    for (rel, parsed_or_err) in parsed_facts {
        match parsed_or_err {
            Ok(f) => {
                facts.insert(rel, f);
            }
            Err(err) => {
                if let Some(old) = previous.get(&rel) {
                    // Keep the old facts AND the old sha256, so the next run retries the parse.
                    facts.insert(rel.clone(), old.facts.clone());
                    shas.insert(rel.clone(), old.sha256.clone());
                    eprintln!("WARN: {rel}: parse failed ({err}) — keeping the previous facts");
                } else {
                    // Never indexed before and unparseable: leave it out (not as empty facts).
                    shas.remove(&rel);
                    eprintln!("WARN: {rel}: parse failed ({err}) — file skipped");
                }
            }
        }
    }
    let parse_ms = parse_started.elapsed().as_millis();
    finish_index(
        store, repo, previous, facts, shas, parsed, reused, started, parse_ms, "worktree",
    )
}

/// One file's facts as they travel from the client to the server (F4): path relative to the repo root,
/// the content hash the client computed, and the extractor's facts. `FileFacts` is the only payload: the
/// server never sees the source text.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FileFactsUpdate {
    pub path: String,
    pub sha256: String,
    pub facts: FileFacts,
    /// The extractor version that produced `facts` (DEF-025). `serde(default)` = 0 for a client that
    /// predates the field, so an old client is refused instead of downgrading a file's facts.
    #[serde(default)]
    pub extractor_version: u32,
}

/// The CLIENT half of the remote index: walk `root`, hash every file, parse only the ones the server does
/// not already have at that hash, and report which paths disappeared.
///
/// `known` is what the server returned for this repo (`path -> sha256`). The client does not need the
/// server's facts: an unchanged file is simply not sent, so the payload is the changed files only.
pub fn collect_updates(
    root: &Path,
    known: &BTreeMap<String, String>,
) -> Result<(Vec<FileFactsUpdate>, Vec<String>)> {
    collect_updates_with(root, known, &amem_codeidx::WalkOptions::default())
}

/// spec-43: collect changed/deleted facts with an explicit walk configuration.
pub fn collect_updates_with(
    root: &Path,
    known: &BTreeMap<String, String>,
    walk: &amem_codeidx::WalkOptions,
) -> Result<(Vec<FileFactsUpdate>, Vec<String>)> {
    let rels = amem_codeidx::walk_rust_with(root, walk).map_err(|e| crate::error::Error::Io {
        path: root.to_path_buf(),
        source: e,
    })?;
    // Read + hash every file (the I/O), then parse the changed ones in parallel (the CPU).
    let mut to_parse: Vec<(String, String, Vec<u8>)> = Vec::new();
    for rel in &rels {
        let full = root.join(rel);
        let bytes = std::fs::read(&full).map_err(|source| crate::error::Error::Io {
            path: full.clone(),
            source,
        })?;
        let sha = amem_codeidx::sha256_hex(&bytes);
        if known.get(rel).map(String::as_str) == Some(sha.as_str()) {
            continue;
        }
        to_parse.push((rel.clone(), sha, bytes));
    }
    let updates: Vec<FileFactsUpdate> = {
        use rayon::prelude::*;
        // F07a: a file that fails to parse is SKIPPED (the server keeps its previous facts); it must
        // not travel as an empty fact set, which wiped the file's subgraph and inbound edges.
        to_parse
            .par_iter()
            .map(|(rel, sha, bytes)| {
                let text = String::from_utf8_lossy(bytes);
                match amem_codeidx::try_parse_rust(rel, &text) {
                    Ok(facts) => Some(FileFactsUpdate {
                        path: rel.clone(),
                        sha256: sha.clone(),
                        facts,
                        extractor_version: EXTRACTOR_VERSION,
                    }),
                    Err(e) => {
                        eprintln!(
                            "WARN: {rel}: parse failed ({e}) — skipped, the server keeps its previous facts"
                        );
                        None
                    }
                }
            })
            .flatten()
            .collect()
    };
    let deleted: Vec<String> = known
        .keys()
        .filter(|k| !rels.contains(k))
        .cloned()
        .collect();
    Ok((updates, deleted))
}

/// O5 (Opus full-codebase review 2026-12-16): the per-repo digest of the sorted `(path, sha256,
/// extractor)` list. Client and server compute it identically so an empty remote update with a
/// matching digest can return before any decode.
pub fn tree_digest(files: &BTreeMap<String, String>, extractor: u32) -> String {
    use sha2::Digest as _;
    let mut h = sha2::Sha256::new();
    for (path, sha) in files {
        h.update(format!("{path}\t{sha}\t{extractor}\n").as_bytes());
    }
    let d = h.finalize();
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// The SERVER half: merge the client's facts into the repo's stored facts and rebuild the graph delta.
///
/// `updates` replace the stored state for those paths; `deleted` remove them. Everything the server
/// already had stays, so resolution still runs over the WHOLE repo (that is what makes an incremental
/// index equal to a full one for inbound edges).
pub fn apply_file_facts(
    store: &dyn crate::store::code_graph::CodeGraphStore,
    repo: &str,
    updates: &[FileFactsUpdate],
    deleted: &[String],
) -> Result<IndexReport> {
    apply_file_facts_digest(store, repo, updates, deleted, None)
}

/// As [`apply_file_facts`], with the client's tree digest (O5): an empty update set whose digest
/// equals the stored one returns immediately (`skipped_write`, `source = "remote-digest-hit"`),
/// skipping the CODE_FILES scan, the JSON decode and the graph build.
pub fn apply_file_facts_digest(
    store: &dyn crate::store::code_graph::CodeGraphStore,
    repo: &str,
    updates: &[FileFactsUpdate],
    deleted: &[String],
    digest: Option<&str>,
) -> Result<IndexReport> {
    if updates.is_empty()
        && deleted.is_empty()
        && let Some(d) = digest
        && store.code_repo_digest(repo)?.as_deref() == Some(d)
    {
        return Ok(IndexReport {
            repo: repo.to_string(),
            files: 0,
            defs: 0,
            symbols: 0,
            edges: 0,
            edge_kinds: BTreeMap::new(),
            symbol_kinds: BTreeMap::new(),
            parsed: 0,
            reused: 0,
            reparsed: 0,
            unresolved_calls: 0,
            rows_written: 0,
            rows_deleted: 0,
            parse_ms: 0,
            write_ms: 0,
            skipped_write: true,
            states_written: 0,
            ms: 0,
            source: "remote-digest-hit".to_string(),
        });
    }
    let started = std::time::Instant::now();
    let parse_started = std::time::Instant::now();
    // DEF-025: refuse facts produced by a different extractor version. An older client used to be able to
    // downgrade a file's facts (they were stored labelled with the SERVER's version, so no later run saw
    // the mismatch and the file was never reparsed); a newer client's facts would be labelled with the
    // older server's version and misread after an upgrade. Only the same version is accepted.
    if let Some(up) = updates
        .iter()
        .find(|u| u.extractor_version != EXTRACTOR_VERSION)
    {
        return Err(crate::error::Error::InvalidConfig(format!(
            "facts for {} were produced by extractor version {}, the server runs {}: reindex with a \
             client of the same version (the payload was refused, nothing was written)",
            up.path, up.extractor_version, EXTRACTOR_VERSION
        )));
    }
    let previous = store.code_files_for_repo(repo)?;
    let mut facts: BTreeMap<String, FileFacts> = BTreeMap::new();
    let mut shas: BTreeMap<String, String> = BTreeMap::new();
    for (path, st) in &previous {
        if deleted.iter().any(|d| d == path) {
            continue;
        }
        facts.insert(path.clone(), st.facts.clone());
        shas.insert(path.clone(), st.sha256.clone());
    }
    for up in updates {
        if deleted.iter().any(|d| d == &up.path) {
            continue;
        }
        facts.insert(up.path.clone(), up.facts.clone());
        shas.insert(up.path.clone(), up.sha256.clone());
    }
    let parsed = updates.len();
    let reused = facts.len().saturating_sub(parsed);
    let parse_ms = parse_started.elapsed().as_millis();
    finish_index(
        store, repo, previous, facts, shas, parsed, reused, started, parse_ms, "remote",
    )
}
