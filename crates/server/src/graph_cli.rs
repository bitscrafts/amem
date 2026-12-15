//! `amem graph node|neighbours|path|topics` (spec-31 R4) — the CLI shape of the navigation routes.
//!
//! The REST routes exist for the hooks and for other services; this exists because the operator, on the production
//! host, has the **deployed binary** and no repo checkout. A question he cannot ask with it is a question he cannot
//! ask at all.
//!
//! Output convention (the project's): tab-separated `key<TAB>value` lines, one fact per line, so a caller greps a field
//! without parsing prose. `--json` emits the whole view as one object for the callers that would rather parse.
//!
//! Exit codes are part of the contract: `0` answered, `2` bad usage/store, **`3` no path found** — a script must be
//! able to branch on "they are not connected" without reading the body.

use std::path::Path;

use agent_memory_core::store::RedbStore;

use crate::config::GraphNavAction;

/// Dispatch one `graph` action. Returns the process exit code.
pub fn run(action: &GraphNavAction) -> i32 {
    match action {
        GraphNavAction::Node {
            name,
            depth,
            limit,
            json,
            data_dir,
        } => with_graph(data_dir, |entities, relations| {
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
        } => with_graph(data_dir, |entities, relations| {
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
        } => with_graph(data_dir, |entities, relations| {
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
        GraphNavAction::Topics { json, data_dir } => {
            with_graph(data_dir, |entities, _relations| {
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
            })
        }
    }
}

/// Open the store, hand the graph to `f`, and turn every failure into an exit code.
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
