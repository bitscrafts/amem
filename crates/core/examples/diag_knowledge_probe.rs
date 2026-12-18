//! DEF-066 diagnosis: for knowledge items on a store COPY, how does the default retrieval path
//! rank the item by its own rarest terms at k=10 vs k=50? Read-only; opens a copy.
//! Usage: cargo run -p agent-memory-core --example diag_knowledge_probe -- <copy data dir> [limit]

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::{Embedder, FastEmbedEmbedder};
use agent_memory_core::eval::{document_frequencies, rarest_terms};
use agent_memory_core::graph_lane::load_corpus;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::telemetry::{is_hold_key, is_knowledge_key};

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() {
    let dir = std::env::args_os()
        .nth(1)
        .expect("usage: <copy data dir> [limit]");
    let limit: usize = std::env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(300);
    let dir = std::path::PathBuf::from(dir);
    let all = load_corpus(&dir);
    let items: Vec<_> = all.into_iter().filter(|i| !is_hold_key(&i.key)).collect();
    let df = document_frequencies(&items);
    let knowledge: Vec<_> = items.iter().filter(|i| is_knowledge_key(&i.key)).collect();
    println!("items={} knowledge={}", items.len(), knowledge.len());
    let embedder = FastEmbedEmbedder::default_model().expect("embedder");
    let dim = embedder.dimension();
    let cfg = MemoryConfig {
        data_dir: dir.clone(),
        embedding_dim: dim,
        calibration_sample_size: 256,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: false,
    };
    let mem = AgentMemory::new(cfg, Box::new(embedder))
        .await
        .expect("memory");
    let (mut hit10, mut hit50, mut miss50, mut tested) = (0u32, 0u32, 0u32, 0u32);
    let mut samples: Vec<String> = Vec::new();
    for item in knowledge.iter().take(limit) {
        let terms = rarest_terms(item, &df, 2);
        if terms.is_empty() {
            continue;
        }
        tested += 1;
        let q = terms.join(" ");
        let r10: Vec<String> = mem
            .retrieve_semantic(None, &q, 10)
            .await
            .expect("r10")
            .into_iter()
            .map(|(i, _)| i.key)
            .collect();
        if r10.contains(&item.key) {
            hit10 += 1;
            continue;
        }
        let r50: Vec<String> = mem
            .retrieve_semantic(None, &q, 50)
            .await
            .expect("r50")
            .into_iter()
            .map(|(i, _)| i.key)
            .collect();
        if let Some(pos) = r50.iter().position(|k| k == &item.key) {
            hit50 += 1;
            if samples.len() < 12 {
                samples.push(format!(
                    "RANK50 pos={} key={} q={:?} top3={:?}",
                    pos + 1,
                    item.key,
                    q,
                    &r50[..r50.len().min(3)]
                ));
            }
        } else {
            miss50 += 1;
            if samples.len() < 24 {
                samples.push(format!(
                    "MISS50 key={} q={:?} top3={:?} content={:?}",
                    item.key,
                    q,
                    &r50[..r50.len().min(3)],
                    item.content.chars().take(60).collect::<String>()
                ));
            }
        }
    }
    println!(
        "tested={tested} hit@10={hit10} hit_only@50={hit50} unreachable@50={miss50} rate@10={:.4} rate@50={:.4}",
        (tested - hit10) as f64 / tested.max(1) as f64,
        (tested - hit10 - hit50) as f64 / tested.max(1) as f64
    );
    for s in samples {
        println!("{s}");
    }
    let _ = is_knowledge_key;
}
