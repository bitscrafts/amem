//! Write-stage timers: what is in the 11 <-> 44 ms ledger write? (Opus review 2026-12-16, M4)
//!
//! Runs 200 hook-shaped ledger writes (`workspace/activity/ledger/YYYYMMDD/call_N`, the content
//! shape the Hermes hooks POST) against a throw-away store twice — concept graph ON and OFF — and
//! prints p50 / p95 / max per stage (embed, redb, hnsw, fulltext, concept graph, total) in
//! microseconds. A stage whose p95 crosses 5 ms is the cost M4 exists to name.
//!
//! Default embedder is `MockEmbedder` (so the `embed` column shows the non-ONNX floor); pass
//! `--fast-embed` (with the `fastembed-onnx` feature built) to measure the real ONNX model.
//!
//! Usage: cargo run -p agent-memory-core --all-features --example write_stage_timers [-- --fast-embed]

use std::path::PathBuf;
use std::time::Duration;

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::{Embedder, MockEmbedder};
use agent_memory_core::memory::{AgentMemory, WriteTimings};
use agent_memory_core::types::{MemoryScope, Metadata};

const WRITES: usize = 200;

fn pct(sorted: &[u64], p: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx]
}

type StageColumn = (&'static str, fn(&WriteTimings) -> u64);

fn table(label: &str, rows: &[WriteTimings]) {
    let cols: [StageColumn; 6] = [
        ("embed", |t| t.embed_us),
        ("redb", |t| t.redb_us),
        ("hnsw", |t| t.hnsw_us),
        ("fulltext", |t| t.fulltext_us),
        ("graph", |t| t.graph_us),
        ("total", |t| t.total_us),
    ];
    println!(
        "{label}\twrites\t{}\tstatus\t{}\tgraph_stage",
        rows.len(),
        rows.len()
    );
    for (name, get) in cols {
        let mut v: Vec<u64> = rows.iter().map(get).collect();
        v.sort_unstable();
        println!(
            "{label}\tstage\t{name}\tp50_us\t{}\tp95_us\t{}\tmax_us\t{}",
            pct(&v, 0.50),
            pct(&v, 0.95),
            v.last().copied().unwrap_or(0)
        );
    }
}

fn meta(topic: &str) -> Metadata {
    Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: vec!["type:insight".to_string()],
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp: chrono::Utc::now(),
        importance: 0.1,
    }
}

async fn run(
    graph: bool,
    embedder_factory: fn() -> Box<dyn Embedder>,
    dir: PathBuf,
) -> anyhow::Result<Vec<WriteTimings>> {
    let cfg = MemoryConfig {
        data_dir: dir,
        embedding_dim: embedder_factory().dimension(),
        calibration_sample_size: 256,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: graph,
    };
    let mem = AgentMemory::new(cfg, embedder_factory()).await?;
    mem.clear_write_timings();
    for i in 0..WRITES {
        let key = format!("workspace/activity/ledger/20261216/call_m4_{i:04}");
        let content = format!(
            "[ledger] tool=terminal status=ok dur_ms={} mem_tool=no task=m4 turn=m4:{i} args={{\"command\":\"ls -la {i}\"}}",
            (i * 37) % 900
        );
        mem.store_insight(&key, &content, meta("workspace")).await?;
    }
    let rows = mem.write_timings();
    mem.flush().await.ok();
    Ok(rows)
}

fn mock_factory() -> Box<dyn Embedder> {
    Box::new(MockEmbedder::new(8))
}

#[cfg(feature = "fastembed-onnx")]
fn fast_factory() -> Box<dyn Embedder> {
    Box::new(
        agent_memory_core::embedder::FastEmbedEmbedder::default_model().expect("fastembed model"),
    )
}

fn main() -> anyhow::Result<()> {
    let fast = std::env::args().any(|a| a == "--fast-embed");
    let embedder_factory: fn() -> Box<dyn Embedder> = if fast {
        #[cfg(feature = "fastembed-onnx")]
        {
            fast_factory
        }
        #[cfg(not(feature = "fastembed-onnx"))]
        {
            eprintln!(
                "--fast-embed requires the `fastembed-onnx` feature; refusing to silently fall back"
            );
            std::process::exit(2);
        }
    } else {
        mock_factory
    };

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let base = std::env::temp_dir().join(format!("amem-m4-{}-{stamp}", std::process::id()));
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()?;

    rt.block_on(async {
        for (label, graph) in [("graph_on", true), ("graph_off", false)] {
            let dir = base.join(label);
            std::fs::create_dir_all(&dir)?;
            let rows = run(graph, embedder_factory, dir).await?;
            table(label, &rows);
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok::<(), anyhow::Error>(())
    })?;
    let _ = std::fs::remove_dir_all(&base);
    Ok(())
}
