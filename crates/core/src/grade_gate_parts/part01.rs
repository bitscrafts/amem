use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::entity_graph::{EntityRecord, RelationRecord};
use crate::entity_reader::{ReaderConfig, context_for_query};
use crate::fulltext::FulltextIndex;
use crate::graph_retrieval::{GraphLaneRetrieved, MatchedRelation};
use crate::types::MemoryItem;

/// The pre-registered bar. Fixed before the run.
pub const G5_MIN_GAIN: f64 = 0.5;

fn trunc(s: &str, n: usize) -> String {
    let t: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        format!("{t}...")
    } else {
        t
    }
}

/// Everything one question's two arms need, built EXACTLY as the judged FULL
/// run builds them — this is the one function both the full run and
/// `--dump-inputs` call, so "the dumped inputs are what the real run would
/// have used" is true by construction, not by promise.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuestionMaterials {
    pub id: usize,
    pub question: String,
    pub gold_key: String,
    pub covered: bool,
    pub gold_rank: Option<usize>,
    pub gold: String,
    pub base_material: String,
    pub graph_material: String,
}

/// The retrieval-side state that is fixed for the whole run and threaded
/// through every question: the FULL run, `--dump-inputs`, and any future
/// caller all pass one of these instead of nine loose parameters, so there is
/// exactly one definition of "what a question needs" instead of one here and
/// another shaped like it at each call site.
pub struct RetrievalContext<'a> {
    pub top_k: usize,
    pub index: &'a FulltextIndex,
    pub items_by_key: &'a HashMap<String, &'a MemoryItem>,
    pub entities: &'a [EntityRecord],
    pub relations: &'a [RelationRecord],
    pub covered_items: &'a std::collections::HashSet<&'a str>,
}

/// Build one question's materials. Returns `None` only when the gold key
/// itself is missing from the corpus (a data problem, not a retrieval miss).
pub fn build_question_materials(
    id: usize,
    question: &str,
    gold_key: &str,
    ctx: &RetrievalContext<'_>,
) -> Option<QuestionMaterials> {
    let gold = ctx.items_by_key.get(gold_key)?;
    let hits = ctx.index.search(question, ctx.top_k).unwrap_or_default();
    let gold_rank = hits.iter().position(|(k, _)| k == gold_key);

    let mut base_material = String::new();
    for (k, _) in &hits {
        if let Some(it) = ctx.items_by_key.get(k) {
            base_material.push_str(&format!("\n[item {k}]\n{}\n", trunc(&it.content, 1200)));
        }
    }
    let rendered = context_for_query(
        question,
        ctx.entities,
        ctx.relations,
        ReaderConfig::default(),
    );
    let graph_material = format!("{base_material}\n\nGRAPH CONTEXT:\n{}", rendered.render());

    Some(QuestionMaterials {
        id,
        question: question.to_string(),
        gold_key: gold_key.to_string(),
        covered: ctx.covered_items.contains(gold_key),
        gold_rank,
        gold: trunc(&gold.content, 1500),
        base_material,
        graph_material,
    })
}

/// spec-26 R10: append the graph LANE's incremental items (those whose key
/// is not already in `base_keys`) after `base_material`, labelled with hop,
/// the entities that led to them, and the path from a seed — so a judge
/// arm built from this material can be traced back to why an item is there.
/// Takes the first `k_lane` surviving items, in `ranked`'s own order.
///
/// `k_lane` is the same `4` the production hook passes to `/graph-lane`
/// (`deploy/hermes/agent-memory-pre.sh`), frozen here (G8): this function
/// does not choose that number, it is handed it.
pub fn build_lane_material(
    base_material: &str,
    base_keys: &HashSet<String>,
    ranked: &[GraphLaneRetrieved],
    k_lane: usize,
) -> String {
    format!(
        "{base_material}{}",
        render_lane_block(base_keys, ranked, k_lane, false)
    )
}

/// spec-27 R7: the `lane-rel` arm's `graph_material` — `base_material`, then
/// a `GRAPH RELATIONS:` block (up to 5 matched relations, in match rank
/// order, each with its evidence count), then the spec-26 lane block exactly
/// as [`build_lane_material`] renders it, except that each item's
/// parenthesised label gains `; relations {via_relations joined " | "}` when
/// the item is cited by a matched relation.
pub fn build_relation_lane_material(
    base_material: &str,
    base_keys: &HashSet<String>,
    ranked: &[GraphLaneRetrieved],
    relations: &[MatchedRelation],
    k_lane: usize,
) -> String {
    let mut out = format!("{base_material}\n\nGRAPH RELATIONS:\n");
    for m in relations.iter().take(MAX_RELATION_LINES) {
        out.push_str(&format!(
            "- {} -> {}: {} (evidence {} items)\n",
            m.source,
            m.target,
            m.description,
            m.evidence_items.len()
        ));
    }
    if relations.is_empty() {
        out.push_str("(none)\n");
    }
    out.push_str(&render_lane_block(base_keys, ranked, k_lane, true));
    out
}

/// Relation lines shown in a `lane-rel` arm's material (spec-27 R7).
pub const MAX_RELATION_LINES: usize = 5;

/// The `\n\nGRAPH LANE ITEMS:\n...` block shared by both lane arms, so the
/// `lane-h*` arms stay byte-identical to their spec-26 output.
fn render_lane_block(
    base_keys: &HashSet<String>,
    ranked: &[GraphLaneRetrieved],
    k_lane: usize,
    with_relations: bool,
) -> String {
    let mut out = String::from("\n\nGRAPH LANE ITEMS:\n");
    let mut any = false;
    for r in ranked
        .iter()
        .filter(|r| !base_keys.contains(&r.item.key))
        .take(k_lane)
    {
        any = true;
        let relations_label = if with_relations && !r.via_relations.is_empty() {
            format!("; relations {}", r.via_relations.join(" | "))
        } else {
            String::new()
        };
        out.push_str(&format!(
            "\n[item {}] (hop {}; via {}; path {}{})\n{}\n",
            r.item.key,
            r.hop,
            r.matched_entities.join(", "),
            r.path.join(" -> "),
            relations_label,
            trunc(&r.item.content, 1200)
        ));
    }
    if !any {
        out.push_str("(none)\n");
    }
    out
}

/// A judged score line as read from `scores.jsonl` (spec-13 R4/R5).
///
/// `base` and `graph` are POSITIONAL, not resolved: `base` is the score the
/// judge gave to whatever occupied "ANSWER A", `graph` is the score it gave to
/// "ANSWER B" -- literally, regardless of which arm was actually there. `swap`
/// (true when the driver placed the GRAPH arm's answer at position "A") is
/// what turns these into the real per-arm scores. This is deliberate: the
/// driver (bash) never has to compute the resolution, so the one place that
/// can get the swap backwards is this module, and it is pinned by a test.
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
pub struct ScoreLine {
    pub id: usize,
    pub base: f64,
    pub graph: f64,
    pub swap: bool,
}

impl ScoreLine {
    /// Resolve the positional (base, graph) fields into the true per-arm
    /// scores, applying `swap`.
    pub fn resolved(&self) -> (f64, f64) {
        if self.swap {
            (self.graph, self.base)
        } else {
            (self.base, self.graph)
        }
    }
}

/// The three win/loss/tie counts, computed identically for the CONFOUNDED and
/// CLEAN populations.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct WinLossTie {
    pub graph_wins: usize,
    pub base_wins: usize,
    pub ties: usize,
}

/// One population's judged summary: means, gain, win/loss/tie.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GateStats {
    pub judged: usize,
    pub mean_base: f64,
    pub mean_graph: f64,
    pub gain: f64,
    pub wlt: WinLossTie,
}

/// Fold resolved (base, graph) pairs into a `GateStats`. `judged == 0` yields
/// all-zero stats rather than a division-by-zero panic or a NaN.
pub fn fold_stats(pairs: &[(f64, f64)]) -> GateStats {
    let judged = pairs.len();
    if judged == 0 {
        return GateStats::default();
    }
    let mean_base = pairs.iter().map(|(b, _)| b).sum::<f64>() / judged as f64;
    let mean_graph = pairs.iter().map(|(_, g)| g).sum::<f64>() / judged as f64;
    let mut wlt = WinLossTie::default();
    for (b, g) in pairs {
        if g > b {
            wlt.graph_wins += 1;
        } else if b > g {
            wlt.base_wins += 1;
        } else {
            wlt.ties += 1;
        }
    }
    GateStats {
        judged,
        mean_base,
        mean_graph,
        gain: mean_graph - mean_base,
        wlt,
    }
}

/// The verdict text for a CLEAN gate computed over `stats`, `None` when there
/// were no CLEAN judged questions at all.
pub fn verdict(stats: &GateStats) -> &'static str {
    if stats.judged == 0 {
        "FAIL -- no CLEAN questions were judged; the gate cannot be computed"
    } else if stats.gain >= G5_MIN_GAIN {
        "PASS -- the context improves answers by the pre-registered margin"
    } else if stats.gain > 0.0 {
        "FAIL -- the context helps slightly, but below the bar where it is worth the cost"
    } else if stats.gain == 0.0 {
        "FAIL -- no measured difference"
    } else {
        "FAIL -- the context makes answers WORSE"
    }
}

/// Full ingest result (spec-13 R4): the CONFOUNDED (all-judged) stats, the
/// CLEAN stats, the CLEAN population size, and how many CLEAN questions were
/// actually judged.
#[derive(Debug, Clone, Default)]
pub struct IngestReport {
    pub confounded: GateStats,
    pub clean: GateStats,
    pub clean_total: usize,
}

impl IngestReport {
    /// R4: "exits non-zero if fewer than half the CLEAN questions were judged".
    pub fn enough_clean_judged(&self) -> bool {
        self.clean.judged * 2 >= self.clean_total
    }
}

/// Ingest `scores.jsonl` lines against the CLEAN-population map (`id ->
/// is_clean`, exactly as computed by the harness from `data_dir` +
/// `questions.jsonl` + `n`, with ZERO judge calls). The swap mapping is
/// applied here, in the one tested place (T4.1).
pub fn ingest_scores(lines: &[ScoreLine], is_clean: &HashMap<usize, bool>) -> IngestReport {
    let mut all_pairs = Vec::new();
    let mut clean_pairs = Vec::new();
    for line in lines {
        let resolved = line.resolved();
        all_pairs.push(resolved);
        if is_clean.get(&line.id).copied().unwrap_or(false) {
            clean_pairs.push(resolved);
        }
    }
    let clean_total = is_clean.values().filter(|&&c| c).count();
    IngestReport {
        confounded: fold_stats(&all_pairs),
        clean: fold_stats(&clean_pairs),
        clean_total,
    }
}
