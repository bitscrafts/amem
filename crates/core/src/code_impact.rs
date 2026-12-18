//! Code-symbol lookup, callers and impact over the in-memory entity-graph snapshot
//! (NEED-021, Opus context-quality review 2026-12-17 §4: the codebase as something an agent
//! can query mid-task instead of receiving code prose in every prompt).
//!
//! Pure functions over `&[EntityRecord]` / `&[RelationRecord]`: no store, no I/O, so they are
//! unit-testable and shared by the MCP tools (`code_symbols`, `code_callers`, `code_impact`).
//! Code symbols are entities with `entity_type == "CODE_SYMBOL"` named
//! `<repo>:<path>::<module>::<symbol>` (see `code_index`); call edges have kind
//! `RELATION_KIND_CALLS` and point caller -> callee.

use crate::entity_graph::{EntityRecord, RELATION_KIND_CALLS, RelationRecord};
use serde::Serialize;

/// One matched code symbol.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SymbolHit {
    pub name: String,
    pub description: String,
}

/// Result of a symbol-name search.
#[derive(Debug, Clone, Serialize)]
pub struct SymbolSearch {
    pub query: String,
    pub repo: Option<String>,
    pub matches: Vec<SymbolHit>,
    pub truncated: bool,
}

/// Incoming `calls` closure from a symbol: who calls it, directly and transitively.
#[derive(Debug, Clone, Serialize)]
pub struct ImpactReport {
    pub symbol: String,
    pub matched: Vec<String>,
    pub direct_callers: Vec<String>,
    pub transitive_callers: Vec<String>,
    pub affected_files: Vec<String>,
    pub depth: u8,
    pub truncated: bool,
}

fn repo_prefix(repo: &str) -> String {
    format!("{repo}:")
}

/// The file part of a code-symbol name `<repo>:<path>::...` (used for `affected_files`).
pub fn file_of_symbol(name: &str) -> Option<String> {
    let after_repo = name.split_once(':')?.1;
    after_repo.split("::").next().map(|s| s.to_string())
}

fn is_code_symbol(e: &EntityRecord) -> bool {
    e.entity_type == "CODE_SYMBOL"
}

/// Search code symbols by case-insensitive substring of the entity name, optionally scoped to
/// one repo (`name` must start with `<repo>:`). Sorted deterministically; `truncated` says when
/// `limit` cut the answer.
pub fn symbol_search(
    entities: &[EntityRecord],
    query: &str,
    repo: Option<&str>,
    limit: usize,
) -> SymbolSearch {
    let q = query.trim().to_lowercase();
    let prefix = repo.map(repo_prefix);
    let mut all: Vec<SymbolHit> = entities
        .iter()
        .filter(|e| is_code_symbol(e))
        .filter(|e| prefix.as_deref().is_none_or(|p| e.name.starts_with(p)))
        .filter(|e| !q.is_empty() && e.name.to_lowercase().contains(&q))
        .map(|e| SymbolHit {
            name: e.name.clone(),
            description: e.description.clone(),
        })
        .collect();
    all.sort_by(|a, b| a.name.cmp(&b.name));
    let truncated = limit > 0 && all.len() > limit;
    if limit > 0 {
        all.truncate(limit);
    }
    SymbolSearch {
        query: query.to_string(),
        repo: repo.map(|r| r.to_string()),
        matches: all,
        truncated,
    }
}

/// Which entity names does `symbol` address? Exact name, or the suffix `::<symbol>` /
/// `.<symbol>` (a module-qualified short name), optionally within one repo.
fn resolve_symbol(entities: &[EntityRecord], symbol: &str, repo: Option<&str>) -> Vec<String> {
    let prefix = repo.map(repo_prefix);
    let sym = symbol.trim();
    if sym.is_empty() {
        return Vec::new();
    }
    let want_key = crate::entity_graph::graph_key(sym);
    entities
        .iter()
        .filter(|e| is_code_symbol(e))
        .filter(|e| prefix.as_deref().is_none_or(|p| e.name.starts_with(p)))
        .filter(|e| {
            e.name == sym
                || crate::entity_graph::graph_key(&e.name) == want_key
                || e.name.ends_with(&format!("::{sym}"))
                || e.name.ends_with(&format!(".{sym}"))
        })
        .map(|e| e.name.clone())
        .collect()
}

/// Callers of `symbol` (direct + transitive via incoming `calls` edges), bounded by `depth`
/// (1 = direct callers only) and `limit` (total callers reported). Returns `None` when the
/// symbol does not resolve to any code entity — "unknown" is not "no callers".
pub fn impact(
    entities: &[EntityRecord],
    relations: &[RelationRecord],
    symbol: &str,
    repo: Option<&str>,
    depth: u8,
    limit: usize,
) -> Option<ImpactReport> {
    let matched = resolve_symbol(entities, symbol, repo);
    if matched.is_empty() {
        return None;
    }
    Some(closure(entities, relations, symbol, matched, depth, limit))
}

/// Callers of EVERY code symbol defined in one file `<repo>:<path>::*` (an edited file: the
/// post-edit impact note answers "what does touching this file reach"). `None` when the file has
/// no indexed symbols in the graph.
pub fn impact_by_file(
    entities: &[EntityRecord],
    relations: &[RelationRecord],
    repo: &str,
    file: &str,
    depth: u8,
    limit: usize,
) -> Option<ImpactReport> {
    let path = file.trim().trim_start_matches('/');
    let prefix = format!("{repo}:{path}::");
    let mut matched: Vec<String> = entities
        .iter()
        .filter(|e| is_code_symbol(e) && e.name.starts_with(&prefix))
        .map(|e| e.name.clone())
        .collect();
    if matched.is_empty() {
        return None;
    }
    matched.sort();
    let label = format!("{repo}:{path}");
    Some(closure(entities, relations, &label, matched, depth, limit))
}

/// Shared callers closure from already-resolved matched symbol names.
fn closure(
    entities: &[EntityRecord],
    relations: &[RelationRecord],
    label: &str,
    matched: Vec<String>,
    depth: u8,
    limit: usize,
) -> ImpactReport {
    let matched_keys: std::collections::HashSet<String> = matched
        .iter()
        .map(|n| crate::entity_graph::graph_key(n))
        .collect();
    let names: std::collections::HashMap<String, String> = entities
        .iter()
        .map(|e| (crate::entity_graph::graph_key(&e.name), e.name.clone()))
        .collect();

    // frontier of entities whose callers are still to be discovered
    let mut frontier: Vec<String> = matched_keys.iter().cloned().collect();
    let mut visited: std::collections::HashSet<String> = matched_keys.clone();
    let mut direct: Vec<String> = Vec::new();
    let mut transitive: Vec<String> = Vec::new();
    let mut truncated = false;
    let mut level = 0u8;
    while level < depth.max(1) && !frontier.is_empty() {
        let mut next: Vec<String> = Vec::new();
        for r in relations {
            if r.kind != RELATION_KIND_CALLS || !frontier.contains(&r.target) {
                continue;
            }
            if visited.insert(r.source.clone()) {
                let name = names
                    .get(&r.source)
                    .cloned()
                    .unwrap_or_else(|| r.source.clone());
                if level == 0 {
                    direct.push(name);
                } else {
                    transitive.push(name);
                }
                next.push(r.source.clone());
            }
        }
        frontier = next;
        level += 1;
        if limit > 0 && direct.len() + transitive.len() >= limit {
            truncated = true;
            break;
        }
    }
    direct.sort();
    transitive.sort();
    let mut total = direct.len() + transitive.len();
    if limit > 0 && total > limit {
        truncated = true;
        direct.truncate(limit);
        let remaining = limit.saturating_sub(direct.len());
        transitive.truncate(remaining);
        total = limit;
    }
    let _ = total;
    let mut files: Vec<String> = direct
        .iter()
        .chain(transitive.iter())
        .filter_map(|n| file_of_symbol(n))
        .collect();
    files.sort();
    files.dedup();
    ImpactReport {
        symbol: label.to_string(),
        matched,
        direct_callers: direct,
        transitive_callers: transitive,
        affected_files: files,
        depth: depth.max(1),
        truncated,
    }
}

#[cfg(test)]
#[path = "code_impact_tests.rs"]
mod tests;
