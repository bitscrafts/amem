/// The shared tail: resolve the merged facts into the graph, diff against the stored ownership, write
/// the delta (or nothing), and report. Both entry points end here.
#[allow(clippy::too_many_arguments)]
fn finish_index(
    store: &dyn crate::store::code_graph::CodeGraphStore,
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
/// equals the symbol's last path segment (`demo-repo:…::cache::fingerprint` -> `fingerprint`) or the whole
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
