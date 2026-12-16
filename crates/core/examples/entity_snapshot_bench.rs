//! Before/after for spec-34: what the entity-graph readers cost from a per-request dump vs from
//! the in-memory snapshot.
//!
//! Run against a COPY of the live store (never the live one: redb is single-writer and the
//! service holds it open):
//!
//! ```sh
//! cargo run -p agent-memory-core --features entity-graph --example entity_snapshot_bench -- /tmp/copy-of-store
//! ```

use std::time::Instant;

use agent_memory_core::entity_graph_nav::{node_view, shortest_path};
use agent_memory_core::entity_reader::{ReaderConfig, context_for_query};
use agent_memory_core::entity_snapshot::EntityGraphSnapshot;
use agent_memory_core::store::RedbStore;

fn main() {
    let dir = std::env::args().nth(1).unwrap_or_else(|| {
        eprintln!("usage: entity_snapshot_bench <data-dir>");
        std::process::exit(2);
    });
    let store = RedbStore::open(std::path::Path::new(&dir)).expect("open store");

    let t = Instant::now();
    let (entities, relations) = store.dump_entity_graph().expect("dump");
    let dump_ms = t.elapsed().as_secs_f64() * 1000.0;
    println!(
        "dump_entity_graph: {} entities, {} relations, {:.1} ms — this is what EVERY request paid",
        entities.len(),
        relations.len(),
        dump_ms
    );

    let t = Instant::now();
    let snap = EntityGraphSnapshot::from_dump(entities, relations, 1);
    let build_ms = t.elapsed().as_secs_f64() * 1000.0;
    println!("snapshot build (boot, once): {:.1} ms", build_ms);

    // A query that hits the graph: 20 iterations, median.
    let mut dump_ctx = Vec::new();
    let mut snap_ctx = Vec::new();
    for _ in 0..20 {
        let t = Instant::now();
        let (e, r) = store.dump_entity_graph().expect("dump");
        let ctx = context_for_query(
            "redb single writer",
            &e,
            &r,
            ReaderConfig {
                max_entities: 6,
                ..Default::default()
            },
        );
        dump_ctx.push((t.elapsed().as_secs_f64() * 1000.0, ctx.render().len()));

        let t = Instant::now();
        let ctx = context_for_query(
            "redb single writer",
            snap.entities(),
            snap.relations(),
            ReaderConfig {
                max_entities: 6,
                ..Default::default()
            },
        );
        snap_ctx.push((t.elapsed().as_secs_f64() * 1000.0, ctx.render().len()));
    }
    dump_ctx.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    snap_ctx.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    println!(
        "graph-context (dump per request):    median {:.1} ms (p50 of 20)",
        dump_ctx[10].0
    );
    println!(
        "graph-context (snapshot in memory):  median {:.1} ms (p50 of 20)",
        snap_ctx[10].0
    );
    assert_eq!(
        dump_ctx[0].1, snap_ctx[0].1,
        "the two paths must return the same rendered context"
    );

    // Where a graph-context request spends its time, per stage, on the same store.
    let t = Instant::now();
    let scoped = agent_memory_core::entity_graph_nav::scope_graph(
        snap.corpus_entities(),
        snap.corpus_relations(),
        "workspace",
        agent_memory_core::entity_graph_nav::ScopeMode::All,
    );
    println!(
        "scope_graph(corpus): {:.1} ms (in_scope={}, total={})",
        t.elapsed().as_secs_f64() * 1000.0,
        scoped.in_scope,
        scoped.total
    );
    let lane = agent_memory_core::graph_retrieval::LaneConfig::default();
    let t = Instant::now();
    let outcome = agent_memory_core::graph_retrieval::graph_lane_run(
        "redb single writer",
        snap.corpus_entities(),
        snap.corpus_relations(),
        ReaderConfig::default(),
        lane,
    );
    println!(
        "graph_lane_run(corpus): {:.1} ms (candidates={})",
        t.elapsed().as_secs_f64() * 1000.0,
        outcome.as_ref().map(|o| o.0.len()).unwrap_or(0)
    );

    // NEED-011: the indexed path the service now uses (precomputed token sets).
    let toks: Vec<&agent_memory_core::entity_reader::EntityTokens> =
        snap.corpus_tokens().iter().collect();
    let mut indexed_ctx = Vec::new();
    for _ in 0..20 {
        let t = Instant::now();
        let ctx = agent_memory_core::entity_reader::context_for_query_indexed(
            "redb single writer",
            snap.corpus_entities(),
            snap.corpus_relations(),
            &toks,
            ReaderConfig {
                max_entities: 6,
                ..Default::default()
            },
        );
        indexed_ctx.push((t.elapsed().as_secs_f64() * 1000.0, ctx.render().len()));
    }
    indexed_ctx.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    println!(
        "graph-context (indexed tokens):      median {:.1} ms (p50 of 20)",
        indexed_ctx[10].0
    );
    assert_eq!(
        indexed_ctx[0].1, snap_ctx[0].1,
        "the indexed path must render the same context as the dump path"
    );
    let t = Instant::now();
    let r = agent_memory_core::graph_retrieval::graph_lane_run_indexed_with(
        "redb single writer",
        snap.corpus_entities(),
        snap.corpus_relations(),
        &toks,
        agent_memory_core::graph_retrieval::PrebuiltIndex {
            adj: Some(snap.corpus_adjacency()),
            by_key: Some(snap.corpus_by_key()),
        },
        ReaderConfig::default(),
        agent_memory_core::graph_retrieval::LaneConfig::default(),
    );
    println!(
        "graph_lane_run_indexed_with(adj): {:.1} ms (candidates={})",
        t.elapsed().as_secs_f64() * 1000.0,
        r.as_ref().map(|o| o.0.len()).unwrap_or(0)
    );

    // node + path on the snapshot
    let some = snap
        .entities()
        .iter()
        .find(|e| !e.name.is_empty())
        .map(|e| e.name.clone())
        .expect("an entity");
    let t = Instant::now();
    let _ = node_view(&some, snap.entities(), snap.relations(), 1, 10);
    println!(
        "node_view(snapshot): {:.2} ms",
        t.elapsed().as_secs_f64() * 1000.0
    );
    let t = Instant::now();
    let p = shortest_path(&some, &some, snap.entities(), snap.relations(), 2, 10_000);
    println!(
        "shortest_path(snapshot, {some}->{some}): {:.2} ms (found={})",
        t.elapsed().as_secs_f64() * 1000.0,
        p.found
    );
}
