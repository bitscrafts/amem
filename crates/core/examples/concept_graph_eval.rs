//! Q3 / NEED-014 — does the concept graph's expansion help or hurt retrieval?
//!
//! The concept graph's only reader is `AgentMemory::retrieve_related` (it expands the query one hop
//! in the co-occurrence graph and runs the same hybrid search). The pre-registered lexical-lane gates
//! (2026-09-25: G1 local recovery, G2 harm 29 gained / 286 lost, G3 thematic) measured the OLD
//! expansion path and failed. This probe measures the CURRENT reader directly on a gold set:
//!
//!   base    = retrieve_semantic(None, question, k)      (plain hybrid search)
//!   related = retrieve_related(topic, question, k)      (concept-graph expanded search)
//!
//! Counts, per question and in total: base hit, related hit, gained (base missed, related hit),
//! lost (base hit, related missed), and mean top-k overlap between the two lists.
//!
//! Usage: concept_graph_eval <data_dir_copy> <questions.jsonl> [k=10]
//!
//! Point it at a COPY of the store — it builds the concept graph at boot and writes the vector cache.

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
    let dir = args.next().unwrap_or_else(|| {
        eprintln!("usage: concept_graph_eval <data_dir_copy> <questions.jsonl> [k=10]");
        std::process::exit(2)
    });
    let questions_path = args.next().unwrap_or_else(|| {
        eprintln!("usage: concept_graph_eval <data_dir_copy> <questions.jsonl> [k=10]");
        std::process::exit(2)
    });
    let k: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(10);

    let text = std::fs::read_to_string(&questions_path)?;
    let questions: Vec<Question> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("parse question line"))
        .collect();
    if questions.is_empty() {
        eprintln!("ERROR: 0 questions in {questions_path}");
        std::process::exit(2);
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()?;

    rt.block_on(async {
        let started = std::time::Instant::now();
        let embedder = tokio::task::block_in_place(FastEmbedEmbedder::default_model)?;
        let dim = embedder.dimension();
        let embedder: Box<dyn Embedder> = Box::new(embedder);
        let config = MemoryConfig {
            data_dir: PathBuf::from(&dir),
            embedding_dim: dim,
            calibration_sample_size: 256,
            vector_backend: VectorBackendKind::Hnsw,
            concept_graph_enabled: true,
        };
        let mem = AgentMemory::new(config, embedder).await?;
        println!(
            "probe\tboot_s\t{:.1}\tquestions\t{}\tk\t{}",
            started.elapsed().as_secs_f64(),
            questions.len(),
            k
        );

        let (mut base_hits, mut rel_hits, mut gained, mut lost) = (0usize, 0usize, 0usize, 0usize);
        let mut overlap_sum = 0f64;
        for q in &questions {
            let base: Vec<String> = mem
                .retrieve_semantic(None, &q.question, k)
                .await?
                .into_iter()
                .map(|(i, _)| i.key)
                .collect();
            let related: Vec<String> = mem
                .retrieve_related("workspace", &q.question, k)
                .await?
                .into_iter()
                .map(|(i, _)| i.key)
                .collect();
            let base_hit = base.iter().any(|x| x == &q.gold_key);
            let rel_hit = related.iter().any(|x| x == &q.gold_key);
            if base_hit {
                base_hits += 1;
            }
            if rel_hit {
                rel_hits += 1;
            }
            let mut ov = 0usize;
            for key in &base {
                if related.contains(key) {
                    ov += 1;
                }
            }
            overlap_sum += ov as f64 / k as f64;
            match (base_hit, rel_hit) {
                (false, true) => {
                    gained += 1;
                    println!("GAINED\t{}\t{}", q.gold_key, q.question);
                }
                (true, false) => {
                    lost += 1;
                    println!("LOST\t{}\t{}", q.gold_key, q.question);
                }
                _ => {}
            }
            println!(
                "question\t{}\tbase_hit\t{}\trelated_hit\t{}\toverlap\t{:.2}",
                q.gold_key,
                base_hit,
                rel_hit,
                ov as f64 / k as f64
            );
        }
        let n = questions.len() as f64;
        println!("total\tquestions\t{}", questions.len());
        println!("total\tbase_hits\t{}", base_hits);
        println!("total\trelated_hits\t{}", rel_hits);
        println!("total\tgained\t{}", gained);
        println!("total\tlost\t{}", lost);
        println!("mean\toverlap@k\t{:.3}", overlap_sum / n);

        // The pre-registered harm bar (G2, 2026-09-25): the lane is only shippable when gained / lost
        // is at least 2 (and lost == 0 would be even better). Report, do not decide.
        let ratio = if lost == 0 {
            f64::INFINITY
        } else {
            gained as f64 / lost as f64
        };
        println!("gate\tgained_over_lost\t{ratio:.2}\tbar\t>=2");
        Ok::<(), anyhow::Error>(())
    })?;
    Ok(())
}
