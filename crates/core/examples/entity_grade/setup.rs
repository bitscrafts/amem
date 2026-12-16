use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::time::Instant;

use agent_memory_core::entity_graph::{EntityRecord, normalise};
use agent_memory_core::entity_reader::{ReaderConfig, context_for_query};
use agent_memory_core::fulltext::FulltextIndex;
use agent_memory_core::grade_gate::{self, RetrievalContext, ScoreLine};
use agent_memory_core::graph_lane::load_corpus;
use agent_memory_core::graph_retrieval::{
    DEFAULT_HOPS, GraphLaneRetrieved, LaneConfig, LaneStats, MatchedRelation, RelationMatchStats,
    match_relations, rank_retrieved,
};
use agent_memory_core::llm::{LlmApi, LlmConfig, OllamaClient};
use agent_memory_core::store::RedbStore;

/// The pre-registered bar. Fixed before the run.
const G5_MIN_GAIN: f64 = 0.5;

/// spec-26 R10: the value the production hook passes to `/graph-lane`
/// (`deploy/hermes/agent-memory-pre.sh`, `k=4`). Frozen here (G8): this
/// binary does not choose the number, it is handed it.
const K_LANE: usize = 4;

/// spec-26 R10: which arm's `graph_material` to dump. `Reader` is today's
/// `entity_reader::context_for_query` rendering (unchanged, byte-identical
/// output); `LaneHops(n)` builds `graph_material` from
/// `graph_retrieval::graph_lane_items_with(hops = n)` via
/// `grade_gate::build_lane_material`. spec-27: `LaneRel` is the lane at
/// `DEFAULT_HOPS` with `relation_targets = true`, rendered by
/// `grade_gate::build_relation_lane_material`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GraphArm {
    Reader,
    LaneHops(u8),
    LaneRel,
}

impl GraphArm {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "reader" => Some(GraphArm::Reader),
            "lane-h1" => Some(GraphArm::LaneHops(1)),
            "lane-h2" => Some(GraphArm::LaneHops(2)),
            "lane-h3" => Some(GraphArm::LaneHops(3)),
            "lane-rel" => Some(GraphArm::LaneRel),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            GraphArm::Reader => "reader",
            GraphArm::LaneHops(1) => "lane-h1",
            GraphArm::LaneHops(2) => "lane-h2",
            GraphArm::LaneHops(3) => "lane-h3",
            GraphArm::LaneHops(_) => unreachable!("LaneConfig::hops is always 1..=3"),
            GraphArm::LaneRel => "lane-rel",
        }
    }
}

/// spec-26 R10: per-question lane stats collected while dumping a
/// `lane-hN` arm, printed as `key<TAB>value` lines so
/// `specs/checks/26h-arms-dump.sh` can report the mean/p95 without
/// re-deriving them from the jsonl.
#[derive(Default)]
struct LaneDumpStats {
    graph_chars: Vec<usize>,
    candidates_total: Vec<usize>,
    seeds: Vec<usize>,
    fanout_capped: Vec<usize>,
    frontier_capped: Vec<usize>,
    hub_items_skipped: Vec<usize>,
    candidates_capped: Vec<usize>,
    latency_ms: Vec<f64>,
    /// spec-27: matched relations rendered into the material (`lane-rel`).
    relations_in_material: Vec<usize>,
    relation_terms: Vec<usize>,
    relation_common_terms_ignored: Vec<usize>,
    relation_relations_matched: Vec<usize>,
    relation_relations_capped: Vec<usize>,
    relation_zero_evidence_skipped: Vec<usize>,
    relation_no_live_evidence: Vec<usize>,
}

fn mean(xs: &[usize]) -> f64 {
    if xs.is_empty() {
        0.0
    } else {
        xs.iter().sum::<usize>() as f64 / xs.len() as f64
    }
}

fn mean_f64(xs: &[f64]) -> f64 {
    if xs.is_empty() {
        0.0
    } else {
        xs.iter().sum::<f64>() / xs.len() as f64
    }
}

fn p95(xs: &[f64]) -> f64 {
    if xs.is_empty() {
        return 0.0;
    }
    let mut sorted = xs.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let idx = ((sorted.len() as f64) * 0.95).ceil() as usize;
    sorted[idx.saturating_sub(1).min(sorted.len() - 1)]
}

/// spec-26 R10: build a `lane-hN` arm's `graph_material` for one question —
/// the traversal, the store-backed rank, and `build_lane_material`, exactly
/// as `AgentMemory::graph_lane_retrieve_with` would (but over the in-memory
/// corpus this binary already holds, since there is no live `AgentMemory`
/// here).
fn build_lane_graph_material(
    hops: u8,
    relation_targets: bool,
    question: &str,
    base_material: &str,
    ctx: &RetrievalContext,
    stats_out: &mut LaneDumpStats,
) -> String {
    let lane = LaneConfig {
        hops,
        relation_targets,
        ..LaneConfig::default()
    };
    let t0 = Instant::now();
    let (candidates, stats, matched): (_, LaneStats, Vec<MatchedRelation>) =
        agent_memory_core::graph_retrieval::graph_lane_run(
            question,
            ctx.entities,
            ctx.relations,
            ReaderConfig::default(),
            lane,
        )
        .expect("hops is a fixed 1..=3 arm constant, always in range");
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let mut retrieved: Vec<GraphLaneRetrieved> = Vec::with_capacity(candidates.len());
    for c in candidates {
        if let Some(item) = ctx.items_by_key.get(&c.key) {
            retrieved.push(GraphLaneRetrieved {
                item: (*item).clone(),
                matched_entities: c.matched_entities,
                entity_count: c.entity_count,
                hop: c.hop,
                seed_count: c.seed_count,
                path: c.path,
                via_relations: c.via_relations,
                relation_count: c.relation_count,
            });
        }
    }
    let ranked = rank_retrieved(retrieved);

    // The same live-evidence rule `AgentMemory::graph_lane_retrieve_with`
    // applies: a matched relation none of whose items resolves is dropped
    // and counted, never shown.
    let mut rstats: RelationMatchStats = stats.relations.clone();
    let mut live: Vec<MatchedRelation> = Vec::with_capacity(matched.len());
    for m in matched {
        if m.evidence_items
            .iter()
            .any(|k| ctx.items_by_key.contains_key(k))
        {
            live.push(m);
        } else {
            rstats.no_live_evidence += 1;
        }
    }

    let hits = ctx.index.search(question, ctx.top_k).unwrap_or_default();
    let base_keys: HashSet<String> = hits.into_iter().map(|(k, _)| k).collect();
    let graph_material = if relation_targets {
        grade_gate::build_relation_lane_material(base_material, &base_keys, &ranked, &live, K_LANE)
    } else {
        grade_gate::build_lane_material(base_material, &base_keys, &ranked, K_LANE)
    };

    stats_out.graph_chars.push(graph_material.chars().count());
    stats_out.candidates_total.push(stats.candidates_total);
    stats_out.seeds.push(stats.seeds);
    stats_out.fanout_capped.push(stats.fanout_capped);
    stats_out.frontier_capped.push(stats.frontier_capped);
    stats_out.hub_items_skipped.push(stats.hub_items_skipped);
    stats_out.candidates_capped.push(stats.candidates_capped);
    stats_out.latency_ms.push(elapsed_ms);
    stats_out
        .relations_in_material
        .push(live.len().min(grade_gate::MAX_RELATION_LINES));
    stats_out.relation_terms.push(rstats.terms);
    stats_out
        .relation_common_terms_ignored
        .push(rstats.common_terms_ignored);
    stats_out
        .relation_relations_matched
        .push(rstats.relations_matched);
    stats_out
        .relation_relations_capped
        .push(rstats.relations_capped);
    stats_out
        .relation_zero_evidence_skipped
        .push(rstats.zero_evidence_skipped);
    stats_out
        .relation_no_live_evidence
        .push(rstats.no_live_evidence);

    graph_material
}

#[derive(Debug, serde::Deserialize, serde::Serialize, Clone)]
struct Question {
    /// The item the question was generated from (the gold answer source).
    gold_key: String,
    question: String,
}

/// Strip a base URL down to its host (and port, if present) -- never a path,
/// query string, or credential. Manual rather than a URL-parsing dependency:
/// the shapes this ever sees are `scheme://host[:port]`.
fn host_only(url: &str) -> &str {
    let after_scheme = url.split("://").nth(1).unwrap_or(url);
    after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(after_scheme)
}


    struct Row {
        gold_rank: Option<usize>,
        graph_covered: bool,
        base_len: usize,
        graph_len: usize,
        ctx_entities: usize,
        ctx_relations: usize,
    }

struct CliArgs {
    dir: String,
    qfile: String,
    n: usize,
    dry: bool,
    dump_inputs_path: Option<String>,
    ingest_scores_path: Option<String>,
    graph_arm: GraphArm,
}

/// Parses argv for the graded-answer eval; `--relation-share` runs and exits here.
fn parse_cli() -> CliArgs {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = args
        .first()
        .cloned()
        .unwrap_or_else(|| "/projects/_tmp/c48-corpus".into());
    let qfile = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| "/projects/_tmp/eval-questions.jsonl".into());
    let n: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(40);
    let dry = args.iter().any(|a| a == "--dry");
    // spec-13 R4: `--dump-inputs <out.jsonl>` and `--ingest-scores <scores.jsonl>`.
    // Both are zero-judge-call modes; neither constructs an `LlmConfig`/client.
    let dump_inputs_path: Option<String> = args
        .iter()
        .position(|a| a == "--dump-inputs")
        .and_then(|i| args.get(i + 1))
        .cloned();
    let ingest_scores_path: Option<String> = args
        .iter()
        .position(|a| a == "--ingest-scores")
        .and_then(|i| args.get(i + 1))
        .cloned();
    // spec-26 R10: `--graph-arm <arm>`, default `reader` (today's behaviour,
    // byte-identical). Any other value must parse to a known lane arm.
    let graph_arm_raw = args
        .iter()
        .position(|a| a == "--graph-arm")
        .and_then(|i| args.get(i + 1))
        .cloned()
        .unwrap_or_else(|| "reader".to_string());
    let graph_arm = GraphArm::parse(&graph_arm_raw).unwrap_or_else(|| {
        eprintln!(
            "FATAL: unknown --graph-arm {graph_arm_raw:?}; expected reader|lane-h1|lane-h2|lane-h3|lane-rel"
        );
        std::process::exit(2);
    });
    // spec-27 R8: `--relation-share <out.tsv>` -- a no-LLM, no-corpus mode.
    // `qfile` holds `{"question", "group"}` lines, not graded questions.
    if let Some(out_path) = args
        .iter()
        .position(|a| a == "--relation-share")
        .and_then(|i| args.get(i + 1))
    {
        std::process::exit(run_relation_share(&dir, &qfile, out_path));
    }
    CliArgs {
        dir,
        qfile,
        n,
        dry,
        dump_inputs_path,
        ingest_scores_path,
        graph_arm,
    }
}

/// Prints the harness sanity block and returns `(ranked, total)`.
fn harness_sanity(rows: &[Row], no_retrieval: usize, top_k: usize) -> (usize, usize) {
    // ---- harness sanity, reported whether or not we go on to judge ---------
    let ranked = rows.iter().filter(|r| r.gold_rank.is_some()).count();
    let total = rows.len();
    let ctx_nonempty = rows.iter().filter(|r| r.ctx_entities > 0).count();
    println!("\n  --- harness sanity (no judge spent) ---");
    println!(
        "    gold item retrieved in top-{top_k} : {ranked}/{total} ({:.1}%)",
        if total > 0 {
            100.0 * ranked as f64 / total as f64
        } else {
            0.0
        }
    );
    println!("    gold NOT retrieved (cannot be helped by context): {no_retrieval}");
    println!(
        "    questions the graph matched something for     : {ctx_nonempty}/{total} ({:.1}%)",
        if total > 0 {
            100.0 * ctx_nonempty as f64 / total as f64
        } else {
            0.0
        }
    );
    let avg_base = rows.iter().map(|r| r.base_len).sum::<usize>() as f64 / total.max(1) as f64;
    let avg_graph = rows.iter().map(|r| r.graph_len).sum::<usize>() as f64 / total.max(1) as f64;
    let avg_ce = rows.iter().map(|r| r.ctx_entities).sum::<usize>() as f64 / total.max(1) as f64;
    let avg_cr = rows.iter().map(|r| r.ctx_relations).sum::<usize>() as f64 / total.max(1) as f64;
    println!("    avg base chars/query  : {avg_base:.0}");
    println!(
        "    avg graph chars/query : {avg_graph:.0}  (context adds {:.0} chars, {avg_ce:.1} entities, {avg_cr:.1} relations)",
        avg_graph - avg_base
    );

    if total > 0 && ranked * 2 < total {
        println!(
            "\n  !! WARNING: fewer than half the questions retrieve their gold item.\n\
             \x20   A gain measured on questions retrieval already fails would be measuring\n\
             \x20   the context's ability to compensate for a retrieval failure, not its\n\
             \x20   ability to improve an answer. Report the gate on the ranked subset."
        );
    }
    (ranked, total)
}

/// Prints the population table and returns the CLEAN count.
fn population_table(rows: &[Row], ranked: usize, top_k: usize) -> usize {
    let total = rows.len();
    // ---- population table: the denominator the gate is allowed to speak about
    //
    // Retrieval and graph coverage are measured separately above, but a
    // question can fail EITHER independently: its gold item might not rank in
    // top-k, or the graph might hold nothing for it (measured today: 8 of 40
    // gold items had no graph coverage at all, from extraction failures). A
    // gate computed over "all judged questions" silently includes questions
    // the graph could not possibly have helped, which confounds the result.
    // CLEAN is the intersection: both preconditions hold.
    let graph_covered = rows.iter().filter(|r| r.graph_covered).count();
    let clean = rows
        .iter()
        .filter(|r| r.gold_rank.is_some() && r.graph_covered)
        .count();
    println!("\n  --- population (denominator discipline) ---");
    println!("    questions                        : {total}");
    println!(
        "    gold retrieved in top-{top_k}          : {ranked}/{total} ({:.1}%)",
        if total > 0 {
            100.0 * ranked as f64 / total as f64
        } else {
            0.0
        }
    );
    println!(
        "    gold graph-covered               : {graph_covered}/{total} ({:.1}%)",
        if total > 0 {
            100.0 * graph_covered as f64 / total as f64
        } else {
            0.0
        }
    );
    println!(
        "    CLEAN (retrieved AND covered)     : {clean}/{total} ({:.1}%)  <- gate population",
        if total > 0 {
            100.0 * clean as f64 / total as f64
        } else {
            0.0
        }
    );

    if total > 0 && clean * 2 < total {
        println!(
            "\n  !! WARNING: fewer than half the questions are CLEAN (gold retrieved AND\n\
             \x20   graph-covered). A gate computed over all judged questions would count\n\
             \x20   questions the graph could not possibly help (no coverage) or that a\n\
             \x20   retrieval failure already dooms; report the gate on CLEAN only."
        );
    }

    clean
}

