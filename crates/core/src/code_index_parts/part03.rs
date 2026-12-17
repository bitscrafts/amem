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
            // OPS-020 (measured on demo-repo's `graph.rs`): an enum declared INSIDE a function body has no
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
            // crate (F9, measured 2026-12-16 on demo-repo's `gc::retire`).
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
