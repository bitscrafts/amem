//! `amem graph node|neighbours|path|topics` (spec-31 R4) — the CLI shape of the navigation routes.
//!
//! Two sources, one answer shape:
//!
//! - **local** (`--data-dir <ABS>`): opens the store. Works while no service holds it (redb is single-writer).
//! - **remote** (`--base-url http://host:7420`, OPS-011): calls the same routes the hook calls. This is the
//!   mode that works against the LIVE service — the local one refuses with `Database already open` while the
//!   service runs, which is every normal moment on the production host.
//!
//! Output convention (the project's): tab-separated `key<TAB>value` lines, one fact per line, so a caller greps a
//! field without parsing prose. `--json` emits the whole view as one object for the callers that would rather
//! parse.
//!
//! Exit codes are part of the contract: `0` answered, `2` bad usage/store/HTTP, **`3` no path / no such node** —
//! a script must be able to branch on "not here" without reading the body.

use std::path::Path;
use std::time::Duration;

use agent_memory_core::store::RedbStore;

use crate::config::GraphNavAction;

/// Percent-encode everything outside RFC 3986 unreserved — entity names contain `:` and `/` (code nodes are
/// `repo:path::symbol`), which would otherwise split the route path.
fn pct(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// One authenticated GET, returning the parsed JSON body.
fn http_get_json(url: &str, token: Option<&str>) -> Result<serde_json::Value, String> {
    // `main` is a multi-thread tokio runtime, so the blocking call steps aside for the workers — and the
    // current-thread runtime is built AND dropped inside `block_in_place` (dropping one in an async context
    // panics: "Cannot drop a runtime in a context where blocking is not allowed").
    tokio::task::block_in_place(|| {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("cannot start a runtime: {e}"))?;
        rt.block_on(async move {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .build()
                .map_err(|e| format!("http client: {e}"))?;
            let mut rb = client.get(url);
            if let Some(t) = token {
                rb = rb.bearer_auth(t);
            }
            let resp = rb.send().await.map_err(|e| format!("GET {url}: {e}"))?;
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                return Err(format!("GET {url} -> {status}: {text}"));
            }
            serde_json::from_str(&text).map_err(|e| format!("GET {url}: unreadable JSON: {e}"))
        })
    })
}

/// Dispatch one `graph` action. Returns the process exit code.
pub fn run(action: &GraphNavAction, base_url: Option<&str>, token: Option<&str>) -> i32 {
    if let Some(base) = base_url {
        return run_remote(action, base.trim_end_matches('/'), token);
    }
    match action {
        GraphNavAction::Node {
            name,
            depth,
            limit,
            json,
            data_dir,
        } => local(data_dir, |entities, relations| {
            match agent_memory_core::entity_graph_nav::node_view(
                name, entities, relations, *depth, *limit,
            ) {
                None => {
                    eprintln!(
                        "not found: entity `{name}` is not in this graph (try `amem graph topics`)"
                    );
                    3
                }
                Some(view) => {
                    if *json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&view).unwrap_or_default()
                        );
                    } else {
                        println!("name\t{}", view.name);
                        println!("type\t{}", view.entity_type);
                        println!("description\t{}", view.description);
                        println!("item_degree\t{}", view.item_degree);
                        println!("relation_degree\t{}", view.relation_degree);
                        for item in &view.items {
                            println!("item\t{item}");
                        }
                        for edge in &view.neighbours {
                            println!(
                                "edge\t{}\t{}\t{}\t{}",
                                edge.direction, edge.other, edge.strength, edge.description
                            );
                        }
                        if view.truncated {
                            println!("truncated\tlimit={limit} cut the neighbourhood");
                        }
                    }
                    0
                }
            }
        }),
        GraphNavAction::Neighbours {
            name,
            limit,
            json,
            data_dir,
        } => local(data_dir, |entities, relations| {
            // The most common walk gets its own verb: `node --depth 1` without the surrounding fields.
            match agent_memory_core::entity_graph_nav::node_view(
                name, entities, relations, 1, *limit,
            ) {
                None => {
                    eprintln!("not found: entity `{name}` is not in this graph");
                    3
                }
                Some(view) => {
                    if *json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&view.neighbours).unwrap_or_default()
                        );
                    } else {
                        for edge in &view.neighbours {
                            println!(
                                "{}\t{}\t{}\t{}",
                                edge.direction, edge.other, edge.strength, edge.description
                            );
                        }
                    }
                    0
                }
            }
        }),
        GraphNavAction::Path {
            from,
            to,
            max_hops,
            json,
            data_dir,
        } => local(data_dir, |entities, relations| {
            let view = agent_memory_core::entity_graph_nav::shortest_path(
                from, to, entities, relations, *max_hops, 20_000,
            );
            if *json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&view).unwrap_or_default()
                );
            } else if view.found {
                println!("found\ttrue");
                println!("hops\t{}", view.hops);
                println!("path\t{}", view.nodes.join(" -> "));
            } else if view.truncated {
                println!("found\tfalse");
                println!(
                    "truncated\tthe work cap stopped the search — raise --max-hops or narrow the pair"
                );
            } else {
                println!("found\tfalse");
            }
            if view.found { 0 } else { 3 }
        }),
        GraphNavAction::Topics { json, data_dir } => local(data_dir, |entities, _relations| {
            let topics = agent_memory_core::entity_graph_nav::topics(entities);
            if *json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&topics).unwrap_or_default()
                );
            } else {
                println!("# derived from the first path segment of each entity's item keys");
                for t in &topics {
                    println!("{}\t{}\t{}", t.topic, t.entities, t.items);
                }
            }
            0
        }),
    }
}

/// The REMOTE path (OPS-011): the same routes the hook calls, against the running service.
fn run_remote(action: &GraphNavAction, base: &str, token: Option<&str>) -> i32 {
    match action {
        GraphNavAction::Node {
            name,
            depth,
            limit,
            json,
            ..
        } => {
            let url = format!(
                "{base}/v1/graph/node/{}?depth={depth}&limit={limit}",
                pct(name)
            );
            match http_get_json(&url, token) {
                Ok(v) => {
                    print_node(&v, *json);
                    0
                }
                Err(e) if e.contains("-> 404") => {
                    eprintln!(
                        "not found: entity `{name}` is not in this graph (try `amem graph topics`)"
                    );
                    3
                }
                Err(e) => {
                    eprintln!("FATAL: {e}");
                    2
                }
            }
        }
        GraphNavAction::Neighbours {
            name, limit, json, ..
        } => {
            let url = format!("{base}/v1/graph/node/{}?depth=1&limit={limit}", pct(name));
            match http_get_json(&url, token) {
                Ok(v) => {
                    let edges = v
                        .get("neighbours")
                        .cloned()
                        .unwrap_or(serde_json::json!([]));
                    if *json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&edges).unwrap_or_default()
                        );
                    } else {
                        for edge in edges.as_array().cloned().unwrap_or_default() {
                            println!(
                                "{}\t{}\t{}\t{}",
                                edge["direction"].as_str().unwrap_or(""),
                                edge["other"].as_str().unwrap_or(""),
                                edge["strength"].as_f64().unwrap_or(0.0),
                                edge["description"].as_str().unwrap_or(""),
                            );
                        }
                    }
                    0
                }
                Err(e) if e.contains("-> 404") => {
                    eprintln!("not found: entity `{name}` is not in this graph");
                    3
                }
                Err(e) => {
                    eprintln!("FATAL: {e}");
                    2
                }
            }
        }
        GraphNavAction::Path {
            from,
            to,
            max_hops,
            json,
            ..
        } => {
            let url = format!(
                "{base}/v1/graph/path?from={}&to={}&max_hops={max_hops}",
                pct(from),
                pct(to)
            );
            match http_get_json(&url, token) {
                Ok(v) => {
                    if *json {
                        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
                    } else {
                        let found = v["found"].as_bool().unwrap_or(false);
                        println!("found\t{found}");
                        if found {
                            println!("hops\t{}", v["hops"].as_u64().unwrap_or(0));
                            let nodes: Vec<String> = v["nodes"]
                                .as_array()
                                .cloned()
                                .unwrap_or_default()
                                .iter()
                                .filter_map(|n| n.as_str().map(|s| s.to_string()))
                                .collect();
                            println!("path\t{}", nodes.join(" -> "));
                        } else if v["truncated"].as_bool().unwrap_or(false) {
                            println!(
                                "truncated\tthe work cap stopped the search — raise --max-hops or narrow the pair"
                            );
                        }
                    }
                    if v["found"].as_bool().unwrap_or(false) {
                        0
                    } else {
                        3
                    }
                }
                Err(e) => {
                    eprintln!("FATAL: {e}");
                    2
                }
            }
        }
        GraphNavAction::Topics { json, .. } => {
            let url = format!("{base}/v1/graph/topics");
            match http_get_json(&url, token) {
                Ok(v) => {
                    if *json {
                        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
                    } else {
                        println!("# {}", v["derived_from"].as_str().unwrap_or("derived"));
                        for t in v["topics"].as_array().cloned().unwrap_or_default() {
                            println!(
                                "{}\t{}\t{}",
                                t["topic"].as_str().unwrap_or(""),
                                t["entities"].as_u64().unwrap_or(0),
                                t["items"].as_u64().unwrap_or(0),
                            );
                        }
                    }
                    0
                }
                Err(e) => {
                    eprintln!("FATAL: {e}");
                    2
                }
            }
        }
    }
}

fn print_node(v: &serde_json::Value, json: bool) {
    if json {
        println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
        return;
    }
    println!("name\t{}", v["name"].as_str().unwrap_or(""));
    println!("type\t{}", v["entity_type"].as_str().unwrap_or(""));
    println!("description\t{}", v["description"].as_str().unwrap_or(""));
    println!("item_degree\t{}", v["item_degree"].as_u64().unwrap_or(0));
    println!(
        "relation_degree\t{}",
        v["relation_degree"].as_u64().unwrap_or(0)
    );
    for item in v["items"].as_array().cloned().unwrap_or_default() {
        println!("item\t{}", item.as_str().unwrap_or(""));
    }
    for edge in v["neighbours"].as_array().cloned().unwrap_or_default() {
        println!(
            "edge\t{}\t{}\t{}\t{}",
            edge["direction"].as_str().unwrap_or(""),
            edge["other"].as_str().unwrap_or(""),
            edge["strength"].as_f64().unwrap_or(0.0),
            edge["description"].as_str().unwrap_or(""),
        );
    }
    if v["truncated"].as_bool().unwrap_or(false) {
        println!("truncated\tthe neighbourhood was cut by --limit");
    }
}

/// Local mode: open the store, hand the graph to `f`, turn every failure into an exit code.
fn local(
    data_dir: &Option<std::path::PathBuf>,
    f: impl FnOnce(
        &[agent_memory_core::entity_graph::EntityRecord],
        &[agent_memory_core::entity_graph::RelationRecord],
    ) -> i32,
) -> i32 {
    let Some(data_dir) = data_dir else {
        eprintln!(
            "FATAL: pass --data-dir <ABS> for a local read, or --base-url http://host:7420 against the running service"
        );
        return 2;
    };
    with_graph(data_dir, f)
}

fn with_graph(
    data_dir: &Path,
    f: impl FnOnce(
        &[agent_memory_core::entity_graph::EntityRecord],
        &[agent_memory_core::entity_graph::RelationRecord],
    ) -> i32,
) -> i32 {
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
    match store.dump_entity_graph() {
        Ok((entities, relations)) => f(&entities, &relations),
        Err(e) => {
            eprintln!("FATAL: cannot read the entity graph: {e}");
            2
        }
    }
}
