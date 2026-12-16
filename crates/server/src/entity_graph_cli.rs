//! `amem entity-graph load|status` (spec-12 R3/R5).
//!
//! A SUBCOMMAND, not a repo script (register C85): the production host has
//! no repo checkout, so a scheduled or operator-run action has to be
//! something the already-deployed binary can do on its own. Compiled only
//! with the `entity-graph` feature, mirroring the same gate on
//! `agent-memory-core`'s graph tables.
//!
//! Both actions print tab-separated `key<TAB>value` lines (the project's
//! standing convention for model-parsable CLI output — see `--version` in
//! `main.rs`), one per fact, so a caller can grep a field without parsing
//! prose.

use std::path::Path;

use agent_memory_core::entity_graph::EntityRecord;
use agent_memory_core::entity_graph_io::build_from_cache;
use agent_memory_core::store::RedbStore;

use crate::config::EntityGraphAction;

/// F09 (Opus full-codebase review 2026-12-16): when a writing subcommand names the SERVING store
/// (same directory as the top-level `--data-dir`), it refuses unless the caller passed
/// `--i-know-this-is-the-live-store`. The service is single-writer; an accidental maintenance run
/// against the live directory is the footgun this guard exists for.
fn live_store_refusal(data_dir: &Path, knows: bool, serving: Option<&Path>) -> Option<i32> {
    let serving = serving?;
    let same = match (
        std::fs::canonicalize(data_dir),
        std::fs::canonicalize(serving),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => data_dir == serving,
    };
    if same && !knows {
        eprintln!(
            "REFUSED: {} is the serving store (top-level --data-dir). Pass --i-know-this-is-the-live-store to proceed.",
            data_dir.display()
        );
        return Some(2);
    }
    None
}

/// Dispatch one `entity-graph` action. Returns the process exit code.
/// `serving` is the top-level `--data-dir` (the serving store), used by the live-store guard.
pub fn run(action: &EntityGraphAction, serving: Option<&Path>) -> i32 {
    match action {
        EntityGraphAction::Load {
            cache,
            report,
            data_dir,
            i_know_this_is_the_live_store,
        } => {
            if let Some(code) =
                live_store_refusal(data_dir, *i_know_this_is_the_live_store, serving)
            {
                return code;
            }
            run_load(cache, *report, data_dir)
        }
        EntityGraphAction::Status { data_dir } => run_status(data_dir),
        EntityGraphAction::Check { data_dir } => run_check(data_dir),
        EntityGraphAction::Drain {
            data_dir,
            i_know_this_is_the_live_store,
            cache,
            limit,
            idle_secs,
            concurrency,
        } => {
            if let Some(code) =
                live_store_refusal(data_dir, *i_know_this_is_the_live_store, serving)
            {
                return code;
            }
            run_drain(data_dir, cache, *limit, *idle_secs, *concurrency)
        }
        EntityGraphAction::Import {
            from,
            data_dir,
            i_know_this_is_the_live_store,
        } => {
            if let Some(code) =
                live_store_refusal(data_dir, *i_know_this_is_the_live_store, serving)
            {
                return code;
            }
            run_import(from, data_dir)
        }
    }
}

/// NEED-003 (minimal) — the entity-extraction drain. `main` is already inside a tokio runtime, so the
/// drain gets its own thread and its own runtime (a second `Runtime::new()` on the main thread panics).
fn run_drain(
    data_dir: &Path,
    cache: &Option<std::path::PathBuf>,
    limit: usize,
    idle_secs: u64,
    concurrency: usize,
) -> i32 {
    let cache_path = cache
        .clone()
        .unwrap_or_else(|| data_dir.join("entity-extraction-cache.jsonl"));
    let dir = data_dir.to_path_buf();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let res = match tokio::runtime::Runtime::new() {
            Ok(rt) => rt.block_on(agent_memory_core::maintenance::drain(
                &dir,
                &cache_path,
                limit,
                idle_secs,
                concurrency,
            )),
            Err(e) => Err(agent_memory_core::error::Error::InvalidConfig(format!(
                "cannot build the async runtime: {e}"
            ))),
        };
        let _ = tx.send(res);
    });
    match rx.recv() {
        Ok(Ok(r)) => {
            println!("task\tentity-graph-drain");
            println!("pending\t{}", r.pending);
            println!("processed\t{}", r.processed);
            println!("ok\t{}", r.ok);
            println!("errors\t{}", r.errors);
            println!("graph_entities\t{}", r.graph_entities);
            println!("graph_relations\t{}", r.graph_relations);
            println!("wrote_graph\t{}", r.wrote_graph);
            0
        }
        Ok(Err(e)) => {
            eprintln!("FATAL: drain refused: {e}");
            1
        }
        Err(_) => {
            eprintln!("FATAL: the drain thread died without a report");
            2
        }
    }
}

/// OPS-020 — report relations whose endpoints are not entities in the store, per kind.
fn run_check(data_dir: &Path) -> i32 {
    let store = match open_store(data_dir) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let counts = match store.entity_graph_counts() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("FATAL: cannot count the graph: {e}");
            return 2;
        }
    };
    let (entities, relations) = (counts.entities, counts.relations);
    let dangling = match store.dangling_relations() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("FATAL: cannot read the relations: {e}");
            return 2;
        }
    };
    println!("task\tentity-graph-check");
    println!("entities\t{entities}");
    println!("relations\t{relations}");
    println!("dangling\t{}", dangling.len());
    let mut per_kind: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for (kind, _, _) in &dangling {
        *per_kind.entry(kind.as_str()).or_default() += 1;
    }
    for (kind, n) in &per_kind {
        println!("dangling_kind\t{kind}\t{n}");
    }
    for (kind, src, tgt) in dangling.iter().take(5) {
        println!("sample\t{kind}\t{src}\t{tgt}");
    }
    if dangling.is_empty() {
        println!("verdict\tOK");
        0
    } else {
        println!("verdict\tDANGLING");
        1
    }
}

/// Open the store at `data_dir`, refusing a relative path up front (the same
/// discipline `main.rs` applies to the serve path: a relative path resolves
/// against the current directory and can silently touch the wrong store).
fn open_store(data_dir: &Path) -> Result<RedbStore, i32> {
    if !data_dir.is_absolute() {
        eprintln!(
            "FATAL: --data-dir must be an ABSOLUTE path, got {data_dir:?}. A relative \
             path resolves against the current directory and can silently open the \
             wrong store."
        );
        return Err(2);
    }
    RedbStore::open(data_dir).map_err(|e| {
        eprintln!("FATAL: cannot open store at {data_dir:?}: {e}");
        2
    })
}

fn run_load(cache: &Path, report: bool, data_dir: &Path) -> i32 {
    println!("task\tentity-graph-load");
    println!("cache\t{}", cache.display());
    println!("data_dir\t{}", data_dir.display());

    let built = match build_from_cache(cache) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("FATAL: cannot read cache {cache:?}: {e}");
            return 2;
        }
    };
    println!("entities_built\t{}", built.entities.len());
    println!("relations_built\t{}", built.relations.len());
    println!("dangling_dropped\t{}", built.stats.dangling_dropped);
    println!("isolated_entities_built\t{}", built.stats.isolated_entities);
    println!("failed_records\t{}", built.failed_records);
    println!("unparseable_lines\t{}", built.unparseable_lines);

    // F09: a checksummed copy of the store precedes any destructive write (load replaces the graph).
    if let Err(e) = agent_memory_core::maintenance::backup_store_file(data_dir) {
        eprintln!("FATAL: cannot back up the store before load: {e}");
        return 2;
    }
    let store = match open_store(data_dir) {
        Ok(s) => s,
        Err(code) => return code,
    };

    // REPLACING, not appending, inside one write transaction — this is what
    // makes a re-run idempotent (T3.4): loading the same cache twice yields
    // identical counts, never a double-count.
    let written = match store.replace_entity_graph(&built.entities, &built.relations) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("FATAL: write failed: {e}");
            return 2;
        }
    };

    // READ BACK: a write that cannot be read is not a write.
    let readback = match store.entity_graph_counts() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("FATAL: cannot read back: {e}");
            return 2;
        }
    };
    let verified = readback == written
        && readback.entities == built.entities.len()
        && readback.relations == built.relations.len();
    println!("written_entities\t{}", written.entities);
    println!("written_relations\t{}", written.relations);
    println!("readback_entities\t{}", readback.entities);
    println!("readback_relations\t{}", readback.relations);
    println!("verified\t{verified}");
    if !verified {
        eprintln!("FATAL: written and read-back counts disagree");
        return 1;
    }

    if report {
        print_report(&built.entities);
    }

    println!("RUN OUTCOME: task=entity-graph-load verdict=OK rc=0");
    0
}

fn run_status(data_dir: &Path) -> i32 {
    println!("task\tentity-graph-status");
    println!("data_dir\t{}", data_dir.display());

    let store = match open_store(data_dir) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let status = match store.entity_graph_status() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("FATAL: cannot read entity-graph status: {e}");
            return 2;
        }
    };

    println!("entities\t{}", status.entities);
    println!("relations\t{}", status.relations);
    println!("isolated_entities\t{}", status.isolated_entities);
    println!("items_with_entity\t{}", status.items_with_entity);
    println!("items_total\t{}", status.items_total);
    // The word "covered" must appear before the fraction on this line — the
    // shape an operator (and the acceptance battery) greps for.
    println!(
        "coverage (items covered / items total)\t{}/{} ({:.1}%)",
        status.items_with_entity,
        status.items_total,
        status.coverage_pct()
    );
    println!("RUN OUTCOME: task=entity-graph-status verdict=OK rc=0");
    0
}

/// The materialised graph, inspected: highest-degree entities and the
/// entity-type distribution. Mirrors `examples/entity_load.rs`'s report
/// section, so this subcommand replaces that example as the operator-facing
/// path (R3: "the deployed binary, not a repo script").
fn print_report(entities: &[EntityRecord]) {
    let mut top: Vec<&EntityRecord> = entities.iter().collect();
    top.sort_by_key(|e| std::cmp::Reverse(e.relation_degree));
    println!("\n  --- highest-degree entities (the graph's hubs) ---");
    for e in top.iter().take(18) {
        println!(
            "    [{:<12}] {:<34} deg={:<4} items={}",
            e.entity_type, e.name, e.relation_degree, e.item_degree
        );
    }

    println!("\n  --- entity type distribution ---");
    let mut by: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for e in entities {
        *by.entry(e.entity_type.as_str()).or_default() += 1;
    }
    let mut bv: Vec<_> = by.into_iter().collect();
    bv.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
    for (t, n) in bv.iter().take(15) {
        println!("    {t:<14} {n}");
    }
}

/// NEED-003 — import the drained copy's corpus entity graph into the target store (service stopped).
fn run_import(from: &Path, data_dir: &Path) -> i32 {
    // F09: `import` replaces the corpus graph in place and took no backup.
    if let Err(e) = agent_memory_core::maintenance::backup_store_file(data_dir) {
        eprintln!("FATAL: cannot back up the store before import: {e}");
        return 2;
    }
    match agent_memory_core::maintenance::import_graph(from, data_dir) {
        Ok(c) => {
            println!("task\tentity-graph-import");
            println!("entities\t{}", c.entities);
            println!("relations\t{}", c.relations);
            0
        }
        Err(e) => {
            eprintln!("FATAL: import refused: {e}");
            1
        }
    }
}
