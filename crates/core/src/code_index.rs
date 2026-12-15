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

use amem_codeidx::{CaseSite, FileFacts};
use serde::{Deserialize, Serialize};

use crate::entity_graph::{
    EntityRecord, RELATION_KIND_CALLS, RELATION_KIND_CASE_OF, RELATION_KIND_CONTAINS,
    RELATION_KIND_IMPORTS, RelationRecord, normalise,
};
use crate::error::Result;
use crate::store::RedbStore;
use crate::types::{MemoryItem, MemoryScope, Metadata};

/// One indexed file: its content hash, the extractor's facts, and the rows it owns.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CodeFileState {
    pub sha256: String,
    pub item_key: String,
    pub facts: FileFacts,
    pub entity_keys: Vec<String>,
    pub relation_ids: Vec<String>,
}

/// What one `amem index` run did. Counts are reported, never rounded away.
#[derive(Debug, Clone, Default, Serialize)]
pub struct IndexReport {
    pub repo: String,
    pub files: usize,
    /// Definitions: symbols other than enum variants.
    pub defs: usize,
    pub symbols: usize,
    pub edges: usize,
    /// Edge count per kind (`contains`, `calls`, `imports`, `case_of`).
    pub edge_kinds: BTreeMap<String, usize>,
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
    pub ms: u128,
    pub source: String,
}

/// Index `root` into `store` under `repo`'s name.
pub fn index_repo(store: &RedbStore, root: &Path, repo: &str) -> Result<IndexReport> {
    let started = std::time::Instant::now();
    let rels = amem_codeidx::walk_rust(root).map_err(|e| crate::error::Error::Io {
        path: root.to_path_buf(),
        source: e,
    })?;

    let parse_started = std::time::Instant::now();
    let previous = store.code_files_all()?;
    let mut facts: BTreeMap<String, FileFacts> = BTreeMap::new();
    let mut shas: BTreeMap<String, String> = BTreeMap::new();
    let mut parsed = 0usize;
    let mut reused = 0usize;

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
            && !old.facts.symbols.is_empty()
        {
            facts.insert(rel.clone(), old.facts.clone());
            reused += 1;
            continue;
        }
        let text = String::from_utf8_lossy(&bytes).into_owned();
        facts.insert(rel.clone(), amem_codeidx::parse_rust(rel, &text));
        parsed += 1;
    }
    let parse_ms = parse_started.elapsed().as_millis();

    let graph = build_graph(repo, &facts);

    // ---- the delta ---------------------------------------------------------------------------
    let write_started = std::time::Instant::now();
    let mut delete_entities: Vec<String> = Vec::new();
    let mut delete_relations: Vec<String> = Vec::new();
    let mut insert_entities: Vec<EntityRecord> = Vec::new();
    let mut insert_relations: Vec<RelationRecord> = Vec::new();
    let mut insert_items: Vec<MemoryItem> = Vec::new();
    let mut new_states: BTreeMap<String, CodeFileState> = BTreeMap::new();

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
        for k in &want_e {
            if !old_e_set.contains(k)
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
            if !old_r_set.contains(id)
                && let Some(r) = graph.relation_by_id.get(id)
            {
                insert_relations.push(r.clone());
            }
        }
        let sha_changed = previous
            .get(rel)
            .map(|s| s.sha256 != shas[rel])
            .unwrap_or(true);
        if sha_changed && let Some(it) = graph.item_by_key.get(&item) {
            insert_items.push(it.clone());
        }
        new_states.insert(
            rel.clone(),
            CodeFileState {
                sha256: shas[rel].clone(),
                item_key: item,
                facts: f.clone(),
                entity_keys: want_e,
                relation_ids: want_r,
            },
        );
    }
    // Files that are gone: every row they owned goes with them.
    for (rel, old) in &previous {
        if !facts.contains_key(rel) {
            delete_entities.extend(old.entity_keys.clone());
            delete_relations.extend(old.relation_ids.clone());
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
    insert_items.sort_by(|a, b| a.key.cmp(&b.key));
    insert_items.dedup_by(|a, b| a.key == b.key);

    let skipped_write = parsed == 0
        && delete_entities.is_empty()
        && delete_relations.is_empty()
        && insert_entities.is_empty()
        && insert_relations.is_empty()
        && insert_items.is_empty()
        && previous.len() == new_states.len();
    if !skipped_write {
        store.apply_code_graph_delta(
            &delete_entities,
            &delete_relations,
            &insert_entities,
            &insert_relations,
            &insert_items,
            &new_states,
        )?;
    }
    let write_ms = write_started.elapsed().as_millis();

    let mut edge_kinds: BTreeMap<String, usize> = BTreeMap::new();
    for r in &graph.relations {
        *edge_kinds.entry(r.kind.clone()).or_default() += 1;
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
        parsed,
        reused,
        reparsed: parsed,
        unresolved_calls: graph.unresolved_calls,
        rows_written,
        rows_deleted,
        parse_ms,
        write_ms,
        skipped_write,
        ms: started.elapsed().as_millis(),
        source: "worktree".to_string(),
    })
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
    items: Vec<MemoryItem>,
    entity_by_key: HashMap<String, EntityRecord>,
    relation_by_id: HashMap<String, RelationRecord>,
    item_by_key: HashMap<String, MemoryItem>,
    entity_keys: HashSet<String>,
    relation_ids: HashSet<String>,
    entities_by_item: HashMap<String, Vec<String>>,
    relations_by_item: HashMap<String, Vec<String>>,
    unresolved_calls: usize,
}

/// Turn per-file facts into the entities, typed relations and file items the store holds.
fn build_graph(repo: &str, facts: &BTreeMap<String, FileFacts>) -> BuiltGraph {
    let mut g = BuiltGraph::default();

    // 1. The global symbol table: final segment -> callable node names (fn/method only).
    let mut callables: HashMap<&str, Vec<String>> = HashMap::new();
    for (rel, f) in facts {
        for s in &f.symbols {
            if s.kind == "fn" || s.kind == "method" {
                let last = s.path.rsplit("::").next().unwrap_or(&s.path);
                callables
                    .entry(last)
                    .or_default()
                    .push(symbol_node(repo, rel, &s.path));
            }
        }
    }

    // 2. Module map: module path -> file, for `crate::...` import resolution.
    let mut modules: HashMap<String, String> = HashMap::new();
    for rel in facts.keys() {
        let m = amem_codeidx::module_of(rel).join("::");
        modules.entry(m).or_insert_with(|| rel.clone());
    }

    for (rel, f) in facts {
        let item = item_key(repo, rel);
        let file = file_node(repo, rel);

        // The file's own item: its skeleton, so a file can be found by what it declares.
        let mut skeleton = format!("{rel}\n");
        for s in &f.symbols {
            if s.kind == "variant" {
                continue;
            }
            skeleton.push_str(&format!("{} {} :{}\n", s.kind, s.path, s.line));
        }
        let item_rec = MemoryItem {
            key: item.clone(),
            content: skeleton,
            metadata: Metadata {
                topic: "code".to_string(),
                related_topics: vec![],
                tags: vec![
                    "code".to_string(),
                    "code-file".to_string(),
                    repo.to_string(),
                ],
                scope: MemoryScope::Global,
                timestamp: chrono::Utc::now(),
                importance: 0.5,
            },
        };
        g.item_by_key.insert(item.clone(), item_rec.clone());
        g.items.push(item_rec);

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
            let container = match s.path.rsplit_once("::") {
                Some((parent, _)) => symbol_node(repo, rel, parent),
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
            let var_node = symbol_node(repo, rel, &format!("{enum_name}::{variant}"));
            let enum_node = symbol_node(repo, rel, enum_name);
            push_edge(
                &mut g,
                &var_node,
                &enum_node,
                "case of",
                RELATION_KIND_CASE_OF,
                &item,
            );
        }

        for call in &f.calls {
            if call.caller.is_empty() {
                continue;
            }
            let cands = match callables.get(call.name.as_str()) {
                Some(c) if c.len() == 1 => c,
                _ => {
                    g.unresolved_calls += 1;
                    continue;
                }
            };
            let callee = &cands[0];
            let caller = symbol_node(repo, rel, &call.caller);
            if normalise(&caller) == normalise(callee) {
                continue;
            }
            push_edge(&mut g, &caller, callee, "calls", RELATION_KIND_CALLS, &item);
        }

        let own_mod = amem_codeidx::module_of(rel);
        for im in &f.imports {
            if let Some(target_rel) = resolve_module(&im.module, &own_mod, &modules) {
                if target_rel == *rel {
                    continue;
                }
                let target = file_node(repo, &target_rel);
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
    }

    g
}

fn add_entity(g: &mut BuiltGraph, rec: EntityRecord, item: &str) {
    let key = normalise(&rec.name);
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
    let from_key = normalise(from);
    let to_key = normalise(to);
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
fn resolve_module(path: &str, own: &[String], modules: &HashMap<String, String>) -> Option<String> {
    let rest = if let Some(r) = path.strip_prefix("crate::") {
        r.to_string()
    } else if let Some(r) = path.strip_prefix("self::") {
        let mut base = own.to_vec();
        base.push(r.to_string());
        base.join("::")
    } else if let Some(r) = path.strip_prefix("super::") {
        let mut base = own.to_vec();
        base.pop();
        base.push(r.to_string());
        base.join("::")
    } else {
        return None;
    };
    let mut parts: Vec<&str> = rest.split("::").collect();
    while !parts.is_empty() {
        let key = parts.join("::");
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
    for (k, v) in [
        ("repo", r.repo.clone()),
        ("files", r.files.to_string()),
        ("defs", r.defs.to_string()),
        ("symbols", r.symbols.to_string()),
        ("edges", r.edges.to_string()),
        ("edge_kinds", kinds),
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
