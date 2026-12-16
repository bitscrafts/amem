//! The code graph (spec-33 / NEED-006): index a codebase into amem's own entity/relation tables.
//!
//! - It reads the WORKING TREE (an agent reads files on disk, not `HEAD`).
//! - A file whose bytes are unchanged is NOT parsed again: its facts come from the last index
//!   (`CODE_FILES`), so a warm re-index costs the hash of every file and nothing else.
//! - The store WRITE is a delta: only the rows whose file changed (or whose resolution changed) are
//!   deleted or inserted, and a run with nothing to change writes nothing at all.
//! - Identity is `repo:path` for a file and `repo:path::symbol_path` for a symbol — never a line,
//!   never a hash. Line and hash are attributes, so an edit moves them without orphaning an edge.
//! - Every fact a file contributes cites that file's item key, so the file OWNS its entities and
//!   relations and a re-index can replace exactly them.
//!
//! Resolution (calls, imports) crosses files, so it runs over the merged facts of every file on each
//! pass; parsing and writing are the incremental parts.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use amem_codeidx::CaseSite;
use serde::{Deserialize, Serialize};

use crate::entity_graph::{
    EntityRecord, RELATION_KIND_CALLS, RELATION_KIND_CASE_OF, RELATION_KIND_CONTAINS,
    RELATION_KIND_IMPORTS, RelationRecord, graph_key,
};
use crate::error::Result;
use crate::store::RedbStore;

/// The extractor's surface, re-exported so callers (server routes, CLI, tests) name one crate.
pub use amem_codeidx::{FileFacts, parse_rust, sha256_hex, walk_rust};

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
pub fn index_repo(store: &RedbStore, root: &Path, repo: &str) -> Result<IndexReport> {
    let started = std::time::Instant::now();
    let rels = amem_codeidx::walk_rust(root).map_err(|e| crate::error::Error::Io {
        path: root.to_path_buf(),
        source: e,
    })?;

    let parse_started = std::time::Instant::now();
    let previous = store.code_files_for_repo(repo)?;
    let mut facts: BTreeMap<String, FileFacts> = BTreeMap::new();
    let mut shas: BTreeMap<String, String> = BTreeMap::new();
    let mut reused = 0usize;
    // Read + hash every file (the I/O), then PARSER the changed ones in parallel (the CPU): measured on
    // orki-ng, reading+hashing 316 files is 51 ms and the syn parse is 303 ms single-threaded.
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
    let rels = amem_codeidx::walk_rust(root).map_err(|e| crate::error::Error::Io {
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
    store: &RedbStore,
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
    store: &RedbStore,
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

/// The shared tail: resolve the merged facts into the graph, diff against the stored ownership, write
/// the delta (or nothing), and report. Both entry points end here.
#[allow(clippy::too_many_arguments)]
fn finish_index(
    store: &RedbStore,
    repo: &str,
    previous: BTreeMap<String, CodeFileState>,
    facts: BTreeMap<String, FileFacts>,
    shas: BTreeMap<String, String>,
    parsed: usize,
    reused: usize,
    started: std::time::Instant,
    parse_ms: u128,
    source: &str,
) -> Result<IndexReport> {
    let graph = build_graph(repo, &facts);

    // ---- the delta ---------------------------------------------------------------------------
    let write_started = std::time::Instant::now();
    let mut delete_entities: Vec<String> = Vec::new();
    let mut delete_relations: Vec<String> = Vec::new();
    let mut insert_entities: Vec<EntityRecord> = Vec::new();
    let mut insert_relations: Vec<RelationRecord> = Vec::new();
    let mut delete_items: Vec<String> = Vec::new();
    let mut delete_files: Vec<String> = Vec::new();
    let mut new_states: BTreeMap<String, CodeFileState> = BTreeMap::new();
    // O6: only files whose sha/extractor changed (or that are new) get their CodeFileState row
    // rewritten — a one-file edit no longer rewrites every state of the repo.
    let mut write_states: BTreeMap<String, CodeFileState> = BTreeMap::new();

    for (rel, f) in &facts {
        let item = item_key(repo, rel);
        let want_e = graph
            .entities_by_item
            .get(&item)
            .cloned()
            .unwrap_or_default();
        let want_r = graph
            .relations_by_item
            .get(&item)
            .cloned()
            .unwrap_or_default();
        let want_e_set: HashSet<&String> = want_e.iter().collect();
        let want_r_set: HashSet<&String> = want_r.iter().collect();
        let (old_e, old_r): (Vec<String>, Vec<String>) = match previous.get(rel) {
            Some(s) => (s.entity_keys.clone(), s.relation_ids.clone()),
            None => (Vec::new(), Vec::new()),
        };
        let old_e_set: HashSet<&String> = old_e.iter().collect();
        let old_r_set: HashSet<&String> = old_r.iter().collect();

        for k in &old_e {
            if !want_e_set.contains(k) && !graph.entity_keys.contains(k) {
                delete_entities.push(k.clone());
            }
        }
        // F07b: a changed file's existing rows are rewritten too (insert overwrites by key), so
        // `@ file:line` descriptions and counts stop going stale after an edit moves a symbol.
        let changed = previous
            .get(rel)
            .map(|s| s.sha256 != f.sha256 || s.extractor != EXTRACTOR_VERSION)
            .unwrap_or(true);
        for k in &want_e {
            if (!old_e_set.contains(k) || changed)
                && let Some(e) = graph.entity_by_key.get(k)
            {
                insert_entities.push(e.clone());
            }
        }
        for id in &old_r {
            if !want_r_set.contains(id) && !graph.relation_ids.contains(id) {
                delete_relations.push(id.clone());
            }
        }
        for id in &want_r {
            if (!old_r_set.contains(id) || changed)
                && let Some(r) = graph.relation_by_id.get(id)
            {
                insert_relations.push(r.clone());
            }
        }
        // F7: no ITEMS row is written for a code file. A row an earlier version wrote is removed when
        // this file changes (or is deleted below); a warm run with nothing changed must stay a no-op.
        let sha_changed = previous
            .get(rel)
            .map(|s| s.sha256 != shas[rel])
            .unwrap_or(false);
        if sha_changed && previous.contains_key(rel) {
            delete_items.push(item.clone());
        }
        let state = CodeFileState {
            sha256: shas[rel].clone(),
            item_key: item,
            facts: f.clone(),
            entity_keys: want_e,
            relation_ids: want_r,
            extractor: EXTRACTOR_VERSION,
        };
        if previous
            .get(rel)
            .is_none_or(|s| s.sha256 != state.sha256 || s.extractor != EXTRACTOR_VERSION)
        {
            write_states.insert(rel.clone(), state.clone());
        }
        new_states.insert(rel.clone(), state);
    }
    // Files that are gone: every row they owned goes with them.
    for (rel, old) in &previous {
        if !facts.contains_key(rel) {
            delete_entities.extend(old.entity_keys.clone());
            delete_relations.extend(old.relation_ids.clone());
            delete_items.push(old.item_key.clone());
            delete_files.push(rel.clone());
        }
    }
    delete_entities.sort();
    delete_entities.dedup();
    delete_relations.sort();
    delete_relations.dedup();
    insert_entities.sort_by(|a, b| a.name.cmp(&b.name));
    insert_entities.dedup_by(|a, b| a.name == b.name);
    insert_relations.sort_by(|a, b| {
        (a.source.as_str(), a.target.as_str(), a.kind.as_str()).cmp(&(
            b.source.as_str(),
            b.target.as_str(),
            b.kind.as_str(),
        ))
    });
    insert_relations
        .dedup_by(|a, b| a.source == b.source && a.target == b.target && a.kind == b.kind);
    delete_items.sort();
    delete_items.dedup();
    delete_files.sort();
    delete_files.dedup();

    let skipped_write = parsed == 0
        && delete_entities.is_empty()
        && delete_relations.is_empty()
        && insert_entities.is_empty()
        && insert_relations.is_empty()
        && delete_items.is_empty()
        && delete_files.is_empty()
        && previous.len() == new_states.len();
    if !skipped_write {
        store.apply_code_graph_delta(
            repo,
            &delete_entities,
            &delete_relations,
            &delete_items,
            &delete_files,
            &insert_entities,
            &insert_relations,
            &write_states,
        )?;
    }
    // O5: keep the repo's tree digest current (server-computed from the merged states) so the next
    // empty remote POST can short-circuit.
    let digest_now = tree_digest(&shas, EXTRACTOR_VERSION);
    if store.code_repo_digest(repo)?.as_deref() != Some(digest_now.as_str()) {
        store.set_code_repo_digest(repo, &digest_now)?;
    }
    let write_ms = write_started.elapsed().as_millis();

    let mut edge_kinds: BTreeMap<String, usize> = BTreeMap::new();
    for r in &graph.relations {
        *edge_kinds.entry(r.kind.clone()).or_default() += 1;
    }
    let mut symbol_kinds: BTreeMap<String, usize> = BTreeMap::new();
    for st in new_states.values() {
        for s in &st.facts.symbols {
            *symbol_kinds.entry(s.kind.clone()).or_default() += 1;
        }
    }
    let rows_written = insert_entities.len() + insert_relations.len();
    let rows_deleted = delete_entities.len() + delete_relations.len();

    Ok(IndexReport {
        repo: repo.to_string(),
        files: new_states.len(),
        defs: new_states.values().map(|s| s.facts.defs()).sum(),
        symbols: new_states.values().map(|s| s.facts.symbols.len()).sum(),
        edges: graph.relations.len(),
        edge_kinds,
        symbol_kinds,
        parsed,
        reused,
        reparsed: parsed,
        unresolved_calls: graph.unresolved_calls,
        rows_written,
        rows_deleted,
        parse_ms,
        write_ms,
        skipped_write,
        states_written: write_states.len(),
        ms: started.elapsed().as_millis(),
        source: source.to_string(),
    })
}

/// Bridge edges (NEED-010): a corpus entity that NAMES a code symbol, as a `mentions` relation.
///
/// The match rule is deliberately narrow so an edge means something: the corpus entity's normalised name
/// equals the symbol's last path segment (`orki-ng:…::cache::fingerprint` -> `fingerprint`) or the whole
/// symbol path. One edge per (entity, symbol), at most `MAX_PER_ENTITY` per entity so a hub name does not
/// fan out; the edge carries up to three of the entity's item keys, so a walk from the symbol reaches the
/// decisions that mention it.
pub fn mentions_for(
    corpus_entities: &[crate::entity_graph::EntityRecord],
    code_symbols: &[crate::entity_graph::EntityRecord],
) -> Vec<crate::entity_graph::RelationRecord> {
    use crate::entity_graph::{RELATION_KIND_MENTIONS, RelationRecord, graph_key, normalise};
    use std::collections::HashMap;
    const MAX_PER_ENTITY: usize = 8;

    let mut by_tail: HashMap<String, Vec<&crate::entity_graph::EntityRecord>> = HashMap::new();
    for s in code_symbols {
        if s.entity_type != "CODE_SYMBOL" {
            continue;
        }
        let (_, tail) = s.name.rsplit_once("::").unwrap_or(("", s.name.as_str()));
        let key = normalise(tail);
        if key.len() >= 3 {
            by_tail.entry(key).or_default().push(s);
        }
    }
    let mut out = Vec::new();
    for e in corpus_entities {
        let key = normalise(&e.name);
        let Some(syms) = by_tail.get(&key) else {
            continue;
        };
        for s in syms.iter().take(MAX_PER_ENTITY) {
            out.push(RelationRecord {
                source: graph_key(&e.name),
                target: graph_key(&s.name),
                description: "mentions".to_string(),
                kind: RELATION_KIND_MENTIONS.to_string(),
                strength: 1.0,
                items: e.items.iter().take(3).cloned().collect(),
            });
        }
    }
    out
}

/// The item key a file owns: `code/<repo>/<path>`.
pub fn item_key(repo: &str, rel: &str) -> String {
    format!("code/{repo}/{rel}")
}

/// Node names (display; the store normalises them for keys).
pub fn file_node(repo: &str, rel: &str) -> String {
    format!("{repo}:{rel}")
}

pub fn symbol_node(repo: &str, rel: &str, path: &str) -> String {
    format!("{repo}:{rel}::{path}")
}

#[derive(Default)]
struct BuiltGraph {
    entities: Vec<EntityRecord>,
    relations: Vec<RelationRecord>,
    entity_by_key: HashMap<String, EntityRecord>,
    relation_by_id: HashMap<String, RelationRecord>,
    entity_keys: HashSet<String>,
    relation_ids: HashSet<String>,
    entities_by_item: HashMap<String, Vec<String>>,
    relations_by_item: HashMap<String, Vec<String>>,
    unresolved_calls: usize,
}

/// The crate root of a repo-relative path: everything before `/src/` (`crates/core/src/lib.rs` -> `crates/core`),
/// or `""` when the path has no `/src/` segment.
fn crate_root_of(rel: &str) -> &str {
    match rel.find("/src/") {
        Some(i) => &rel[..i],
        None => {
            if rel.starts_with("src/") {
                ""
            } else {
                rel.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
            }
        }
    }
}

/// A callable candidate: its node name, the file that defines it, that file's crate root, and whether it
/// is a method (`impl` member) — a free call cannot reach a method and a method call cannot reach a free
/// function, so the two shapes resolve against disjoint candidate sets (F9, 2026-12-16).
#[derive(Clone)]
struct Candidate {
    node: String,
    file: String,
    crate_root: String,
    is_method: bool,
}

/// Turn per-file facts into the entities and typed relations the store holds (F9/F10, 2026-12-15).
///
/// Two resolutions became scoped instead of global:
///
/// - **modules** are keyed `(crate_root, module)` — every crate's `lib.rs` used to be module `""` and
///   `core/config.rs` collided with `server/config.rs`, the first one winning. A `use crate::...` now resolves
///   inside the caller's own crate, and `use <crate_dir>::...` crosses crates when the first segment names a
///   crate root's directory (`core`, `server`, …).
/// - **calls** are resolved in tiers: same file, then a file the caller imports, then the caller's crate, then
///   a name unique across the repo. The old rule (unique final name only) resolved `x.insert()` to the one
///   `insert` in the repo and dropped every `new`/`run` as ambiguous.
fn build_graph(repo: &str, facts: &BTreeMap<String, FileFacts>) -> BuiltGraph {
    let mut g = BuiltGraph::default();

    // 1. The symbol table: final segment -> callable candidates.
    let mut callables: HashMap<&str, Vec<Candidate>> = HashMap::new();
    for (rel, f) in facts {
        let root = crate_root_of(rel).to_string();
        for s in &f.symbols {
            if s.kind == "fn" || s.kind == "method" {
                let last = s.path.rsplit("::").next().unwrap_or(&s.path);
                callables.entry(last).or_default().push(Candidate {
                    node: symbol_node(repo, rel, &s.path),
                    file: rel.clone(),
                    crate_root: root.clone(),
                    is_method: s.kind == "method",
                });
            }
        }
    }

    // 2. Module map keyed by (crate root, module path), and crate dirs for cross-crate imports.
    let mut modules: HashMap<(String, String), String> = HashMap::new();
    let mut crate_names: HashMap<String, String> = HashMap::new();
    for rel in facts.keys() {
        let root = crate_root_of(rel).to_string();
        let m = amem_codeidx::module_of(rel).join("::");
        modules
            .entry((root.clone(), m))
            .or_insert_with(|| rel.clone());
        if !root.is_empty()
            && let Some(dir) = root.rsplit('/').next()
        {
            crate_names
                .entry(dir.replace('-', "_"))
                .or_insert_with(|| root.clone());
        }
    }

    // 3. Resolve every file's imports once: the call tier-2 needs the imported files.
    let mut imports_of: HashMap<String, Vec<String>> = HashMap::new();
    for (rel, f) in facts {
        let own_root = crate_root_of(rel).to_string();
        let own_mod = amem_codeidx::module_of(rel);
        let mut out = Vec::new();
        for im in &f.imports {
            if let Some(target) =
                resolve_module(&im.module, &own_root, &own_mod, &modules, &crate_names)
                && target != *rel
            {
                out.push(target);
            }
        }
        out.sort();
        out.dedup();
        imports_of.insert(rel.clone(), out);
    }

    for (rel, f) in facts {
        let item = item_key(repo, rel);
        let file = file_node(repo, rel);
        // `mp` is the file's module prefix with a trailing `::` (empty for lib.rs/main.rs/mod.rs).
        let mod_j = amem_codeidx::module_of(rel).join("::");
        let mp = if mod_j.is_empty() {
            String::new()
        } else {
            format!("{mod_j}::")
        };
        let module_prefix = mp.clone();

        add_entity(
            &mut g,
            EntityRecord {
                name: file.clone(),
                entity_type: "CODE_FILE".to_string(),
                description: format!(
                    "code file {rel} ({} defs, {} symbols)",
                    f.defs(),
                    f.symbols.len()
                ),
                items: vec![item.clone()],
                ..Default::default()
            },
            &item,
        );
        for s in &f.symbols {
            let node = symbol_node(repo, rel, &s.path);
            add_entity(
                &mut g,
                EntityRecord {
                    name: node.clone(),
                    entity_type: "CODE_SYMBOL".to_string(),
                    description: format!("{} {} @ {rel}:{}", s.kind, s.path, s.line),
                    items: vec![item.clone()],
                    ..Default::default()
                },
                &item,
            );
            // `s.path` is module-qualified by the extractor (`cache::foo` for cache.rs). The container is the
            // enclosing symbol IN THE SAME FILE — strip the module prefix to find it — or the file itself at
            // top level. (Before this, the container was `repo:path::cache`, a node that never existed, so
            // the contains edges of every file with a module name pointed from a phantom.)
            let local = s
                .path
                .strip_prefix(&module_prefix)
                .unwrap_or(s.path.as_str());
            let container = match local.rsplit_once("::") {
                Some((parent, _)) => {
                    let cand = symbol_node(repo, rel, &format!("{mp}{parent}"));
                    if g.entity_keys.contains(&graph_key(&cand)) {
                        cand
                    } else {
                        file.clone()
                    }
                }
                None => file.clone(),
            };
            push_edge(
                &mut g,
                &container,
                &node,
                "contains",
                RELATION_KIND_CONTAINS,
                &item,
            );
        }

        for CaseSite {
            variant, enum_name, ..
        } in &f.cases
        {
            // Same qualification trap: `enum_name` is the bare ident, the entity is `mp::Enum`.
            // OPS-020 (measured on orki-ng's `graph.rs`): an enum declared INSIDE a function body has no
            // entity in the graph (the extractor does not emit symbols for fn-local items) but its variants
            // did produce a case site — the edge pointed at a node that never exists. Only write it when
            // the enum entity is really there.
            let var_node = symbol_node(repo, rel, &format!("{mp}{enum_name}::{variant}"));
            let enum_node = symbol_node(repo, rel, &format!("{mp}{enum_name}"));
            if !g.entity_keys.contains(&graph_key(&enum_node)) {
                continue;
            }
            push_edge(
                &mut g,
                &var_node,
                &enum_node,
                "case of",
                RELATION_KIND_CASE_OF,
                &item,
            );
        }

        let own_root = crate_root_of(rel);
        let imported = imports_of.get(rel).cloned().unwrap_or_default();
        for call in &f.calls {
            if call.caller.is_empty() {
                continue;
            }
            // A method call (`x.foo()`) resolves only against methods, a free call only against free
            // functions: `trash.join(..)` on a PathBuf used to resolve to the one repo `fn join` in another
            // crate (F9, measured 2026-12-16 on orki-ng's `gc::retire`).
            // A METHOD call (`x.foo()`) can only reach a method. A PATH call (`foo()` or `S::new()`) can reach
            // a free function OR an associated function — the extractor records no receiver, so a method in
            // `impl S` is a valid callee for `S::new()` (N4-review 3b: filtering it out dropped every
            // `Type::assoc()` call).
            let want_method = call.method;
            let all: Vec<&Candidate> = match callables.get(call.name.as_str()) {
                Some(v) => v
                    .iter()
                    .filter(|c| if want_method { c.is_method } else { true })
                    .collect(),
                None => Vec::new(),
            };
            if all.is_empty() {
                g.unresolved_calls += 1;
                continue;
            }
            // tiers: same file -> (free calls only: an imported file) -> the caller's crate -> unique repo-wide.
            // A method call has no import tier: the receiver's type is not named by the `use` list.
            let same_file: Vec<&Candidate> =
                all.iter().filter(|c| c.file == *rel).copied().collect();
            let from_import: Vec<&Candidate> = if want_method {
                Vec::new()
            } else {
                all.iter()
                    .filter(|c| imported.iter().any(|i| i == &c.file))
                    .copied()
                    .collect()
            };
            let same_crate: Vec<&Candidate> = all
                .iter()
                .filter(|c| c.crate_root == own_root)
                .copied()
                .collect();
            let pool: Vec<&Candidate> = if same_file.len() == 1 {
                same_file
            } else if from_import.len() == 1 {
                from_import
            } else if same_crate.len() == 1 {
                same_crate
            } else if all.len() == 1 {
                all.clone()
            } else if !same_file.is_empty() {
                same_file
            } else if !from_import.is_empty() {
                from_import
            } else if !same_crate.is_empty() {
                same_crate
            } else {
                Vec::new()
            };
            if pool.len() != 1 {
                g.unresolved_calls += 1;
                continue;
            }
            let callee = &pool[0].node;
            let caller = symbol_node(repo, rel, &call.caller);
            if graph_key(&caller) == graph_key(callee) {
                continue;
            }
            push_edge(&mut g, &caller, callee, "calls", RELATION_KIND_CALLS, &item);
        }

        for target_rel in &imported {
            let target = file_node(repo, target_rel);
            push_edge(
                &mut g,
                &file,
                &target,
                "imports",
                RELATION_KIND_IMPORTS,
                &item,
            );
        }
    }

    g
}

fn add_entity(g: &mut BuiltGraph, rec: EntityRecord, item: &str) {
    let key = graph_key(&rec.name);
    if g.entity_keys.insert(key.clone()) {
        g.entity_by_key.insert(key.clone(), rec.clone());
        g.entities.push(rec);
    }
    let entry = g.entities_by_item.entry(item.to_string()).or_default();
    if !entry.contains(&key) {
        entry.push(key);
    }
}

fn push_edge(g: &mut BuiltGraph, from: &str, to: &str, description: &str, kind: &str, item: &str) {
    let from_key = graph_key(from);
    let to_key = graph_key(to);
    if from_key == to_key {
        return;
    }
    let rec = RelationRecord {
        source: from_key,
        target: to_key,
        description: description.to_string(),
        kind: kind.to_string(),
        strength: 1.0,
        items: vec![item.to_string()],
    };
    let id = RelationRecord::edge_id(&rec.source, &rec.target, &rec.description, &rec.kind);
    if g.relation_ids.insert(id.clone()) {
        g.relation_by_id.insert(id.clone(), rec.clone());
        g.relations.push(rec);
    }
    let entry = g.relations_by_item.entry(item.to_string()).or_default();
    if !entry.contains(&id) {
        entry.push(id);
    }
}

/// Resolve a `use` path to a file: `crate::a::b::Thing` → the longest module prefix that exists.
fn resolve_module(
    path: &str,
    own_root: &str,
    own: &[String],
    modules: &HashMap<(String, String), String>,
    crate_names: &HashMap<String, String>,
) -> Option<String> {
    // (crate root, module path)
    let (root, rest) = if let Some(r) = path.strip_prefix("crate::") {
        (own_root.to_string(), r.to_string())
    } else if let Some(r) = path.strip_prefix("self::") {
        let mut base = own.to_vec();
        base.push(r.to_string());
        (own_root.to_string(), base.join("::"))
    } else if let Some(r) = path.strip_prefix("super::") {
        let mut base = own.to_vec();
        base.pop();
        base.push(r.to_string());
        (own_root.to_string(), base.join("::"))
    } else {
        // `use <crate>::...` — only if the first segment names a crate dir in this repo
        let mut parts = path.splitn(2, "::");
        let first = parts.next().unwrap_or("");
        let rest = parts.next()?;
        let root = crate_names.get(first)?;
        (root.clone(), rest.to_string())
    };
    let mut parts: Vec<&str> = rest.split("::").collect();
    while !parts.is_empty() {
        let key = (root.clone(), parts.join("::"));
        if let Some(rel) = modules.get(&key) {
            return Some(rel.clone());
        }
        parts.pop();
    }
    None
}

/// The report as the project's tab-separated `key<TAB>value` lines.
pub fn render_report(r: &IndexReport) -> String {
    let mut out = String::new();
    let kinds: String = r
        .edge_kinds
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(",");
    let sym_kinds: String = r
        .symbol_kinds
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(",");
    for (k, v) in [
        ("repo", r.repo.clone()),
        ("files", r.files.to_string()),
        ("defs", r.defs.to_string()),
        ("symbols", r.symbols.to_string()),
        ("edges", r.edges.to_string()),
        ("edge_kinds", kinds),
        ("symbol_kinds", sym_kinds),
        ("parsed", r.parsed.to_string()),
        ("reused", r.reused.to_string()),
        ("reparsed", r.reparsed.to_string()),
        ("unresolved_calls", r.unresolved_calls.to_string()),
        ("rows_written", r.rows_written.to_string()),
        ("rows_deleted", r.rows_deleted.to_string()),
        ("parse_ms", r.parse_ms.to_string()),
        ("write_ms", r.write_ms.to_string()),
        ("skipped_write", r.skipped_write.to_string()),
        ("ms", r.ms.to_string()),
        ("source", r.source.clone()),
    ] {
        out.push_str(&format!("{k}\t{v}\n"));
    }
    out
}
