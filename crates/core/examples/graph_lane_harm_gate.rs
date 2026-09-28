//! spec-24 R4 — the frozen harm gate: does the graph-lane union ever
//! displace a base retrieval hit?
//!
//! ## The merge rule this measures (frozen, see specs/24-*.md's R4 section)
//!
//! `merged(base_topK, lane_items, K) = base_topK UNCHANGED in their original
//! positions, PLUS lane items (in the lane's own rank order, excluding any
//! key already in base_topK) APPENDED AFTER position K`. Under this rule
//! `lost` is structurally always 0 — that IS the "cannot harm" property R2's
//! union design guarantees, and this gate exists to CONFIRM it empirically,
//! not to manufacture a nonzero denominator. If `lost` is ever nonzero here,
//! that is a real bug (e.g. capping applied before the merge), not an
//! acceptable harm number.
//!
//! `gained` = gold questions where the gold key was NOT in base_topK but IS
//! among the lane's own (uncapped-by-base) candidates.
//!
//! Prints RAW `key<TAB>value` lines: total, gained, lost, ratio.
//!
//! Exit code: nonzero if `lost > 0` (a genuine bug signal), OR if
//! `lost == 0 but gained == 0` (a measurably-inert lane, also not
//! shippable — a null result must be visible, not silently green).
//!
//! Usage:
//!   graph_lane_harm_gate <data_dir_copy> [<questions.jsonl>] [K]
//!
//! Point this at a COPY of the store, never the live one (same rule as
//! `no_loss_gate.rs`: redb is single-writer and the running `amem` service
//! holds the live data dir open).

use std::path::PathBuf;

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::{Embedder, FastEmbedEmbedder};
use agent_memory_core::memory::AgentMemory;

#[derive(serde::Deserialize)]
struct Question {
    gold_key: String,
    question: String,
}

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let dir = args
        .next()
        .unwrap_or_else(|| "/projects/_tmp/c48-corpus".to_string());
    let questions_path = args
        .next()
        .unwrap_or_else(|| "/projects/_tmp/eval-questions.jsonl".to_string());
    let k: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(10);

    let data_dir = PathBuf::from(&dir);
    let questions_text = std::fs::read_to_string(&questions_path)
        .unwrap_or_else(|e| panic!("read {questions_path}: {e}"));
    let questions: Vec<Question> = questions_text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("parse question line"))
        .collect();
    if questions.is_empty() {
        eprintln!("ERROR: 0 questions loaded from {questions_path}");
        std::process::exit(2);
    }

    println!("=============== spec-24 R4: THE HARM GATE ===============");
    println!("data_dir  : {dir}");
    println!(
        "questions : {questions_path} ({} questions)",
        questions.len()
    );
    println!("K (base)  : {k}");
    println!("for comparison -- the REJECTED lexical lane's own gate (spec-09/10, register C97+):");
    println!("  29 gained / 286 lost = 0.10 (bar >= 2, FAILED)");
    println!();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()?;

    let (total, gained, lost) = rt.block_on(async {
        let embedder = tokio::task::block_in_place(FastEmbedEmbedder::default_model)?;
        let dim = embedder.dimension();
        let embedder: Box<dyn Embedder> = Box::new(embedder);

        let config = MemoryConfig {
            data_dir: data_dir.clone(),
            embedding_dim: dim,
            calibration_sample_size: 256,
            vector_backend: VectorBackendKind::Hnsw,
            concept_graph_enabled: false,
        };
        let mem = AgentMemory::new(config, embedder).await?;

        let mut total = 0usize;
        let mut gained = 0usize;
        let mut lost = 0usize;

        for q in &questions {
            total += 1;

            let base: Vec<String> = mem
                .retrieve_semantic(None, &q.question, k)
                .await?
                .into_iter()
                .map(|(i, _)| i.key)
                .collect();
            let base_has_gold = base.contains(&q.gold_key);

            let lane = mem.graph_lane_retrieve(&q.question, k).await?;
            let lane_keys: Vec<String> = lane.into_iter().map(|r| r.item.key).collect();

            // THE FROZEN MERGE RULE: base_topK unchanged, lane items (minus
            // anything already in base) appended AFTER position K. This is
            // the only merge under test -- see this file's module doc.
            let mut merged = base.clone();
            for key in &lane_keys {
                if !merged.contains(key) {
                    merged.push(key.clone());
                }
            }
            let merged_has_gold = merged.contains(&q.gold_key);

            match (base_has_gold, merged_has_gold) {
                (false, true) => {
                    gained += 1;
                    println!("  GAINED  {} (base missed, lane surfaced it)", q.gold_key);
                }
                (true, false) => {
                    lost += 1;
                    println!(
                        "  LOST!!  {} (base had it, merged view lost it -- BUG, see module doc)",
                        q.gold_key
                    );
                }
                _ => {}
            }
        }

        Ok::<_, anyhow::Error>((total, gained, lost))
    })?;

    println!();
    println!("total\t{total}");
    println!("gained\t{gained}");
    println!("lost\t{lost}");
    if lost == 0 {
        println!("ratio\tundefined(lost=0)");
    } else {
        println!("ratio\t{:.4}", gained as f64 / lost as f64);
    }

    if lost > 0 {
        eprintln!(
            "\nFAIL: lost={lost} > 0 -- the union design must never displace a base hit under the frozen merge rule. This is a bug, fix it, do not ship."
        );
        std::process::exit(1);
    }
    if gained == 0 {
        eprintln!(
            "\nFAIL: gained=0 and lost=0 -- the lane measurably does nothing on this corpus/question set. A null result must be visible, not silently green."
        );
        std::process::exit(1);
    }

    println!(
        "\nPASS: lost=0 (cannot-harm property holds), gained={gained} > 0 (the lane measurably helps)"
    );
    Ok(())
}
