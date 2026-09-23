//! Is a label-free PRECISION measure viable on this corpus?
//!
//! `no_loss_probe` measures REACHABILITY — whether an item can be found at all.
//! An item can be reachable and WRONG. The proposed precision measure uses
//! shared non-trivial tags as a pseudo-label: if two items carry a meaningful
//! tag in common they are relevant to each other. That only works if the corpus
//! HAS shared non-trivial tags in useful numbers.
//!
//! This example answers the viability question with numbers instead of assuming
//! it. Reporting "not viable" is an acceptable and useful answer — the same
//! discipline that closed C48 (the lane was measured, and did not ship).
//!
//! Read-only over a COPY — redb is single-writer and the service holds the live
//! dir. Usage: `precision_viability <data_dir_copy> [k]`

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::{Embedder, FastEmbedEmbedder};
use agent_memory_core::eval::{document_frequencies, rarest_terms};
use agent_memory_core::graph_lane::load_corpus;
use agent_memory_core::memory::AgentMemory;

/// Tags that carry no topical meaning: the `type:` namespace and the markers
/// that only record lifecycle state.
fn is_trivial_tag(t: &str) -> bool {
    t.starts_with("type:")
        || t == "pinned"
        || t.starts_with("cites:")
        || t.starts_with("synthesis-")
}

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let dir = args
        .next()
        .expect("usage: precision_viability <data_dir_copy> [k]");
    let k: usize = args.next().map(|s| s.parse().unwrap()).unwrap_or(10);
    let data_dir = PathBuf::from(dir);

    let items = load_corpus(&data_dir);
    let n = items.len();
    if n == 0 {
        eprintln!(
            "ERROR: 0 items from {} — refusing to measure an empty store",
            data_dir.display()
        );
        std::process::exit(2);
    }
    println!("items\t{n}");

    // ---- tag distribution: is there a signal to build a label from? -------
    let mut tag_items: HashMap<String, usize> = HashMap::new();
    let mut with_non_trivial = 0usize;
    let mut related_topics_nonempty = 0usize;
    for it in &items {
        let mut seen = HashSet::new();
        let mut any_nt = false;
        for t in &it.metadata.tags {
            if seen.insert(t.clone()) && !is_trivial_tag(t) {
                *tag_items.entry(t.clone()).or_insert(0) += 1;
                any_nt = true;
            }
        }
        if any_nt {
            with_non_trivial += 1;
        }
        if !it.metadata.related_topics.is_empty() {
            related_topics_nonempty += 1;
        }
    }
    println!("items_with_non_trivial_tag\t{with_non_trivial}");
    println!("distinct_non_trivial_tags\t{}", tag_items.len());
    println!("items_with_related_topics\t{related_topics_nonempty}");

    let mut shared: Vec<(String, usize)> = tag_items
        .iter()
        .filter(|(_, c)| **c >= 2)
        .map(|(t, c)| (t.clone(), *c))
        .collect();
    println!("tags_shared_by_2plus\t{}", shared.len());
    shared.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    println!("-- most shared non-trivial tags --");
    for (t, c) in shared.iter().take(12) {
        println!("tag\t{t}\t{c}");
    }

    // ---- the proposed measure, measured ----------------------------------
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()?;

    let (examined, shared_total, shared_hits) = rt.block_on(async {
        let embedder = tokio::task::block_in_place(FastEmbedEmbedder::default_model)?;
        let dim = embedder.dimension();
        let embedder: Box<dyn Embedder> = Box::new(embedder);
        let config = MemoryConfig {
            data_dir: data_dir.clone(),
            embedding_dim: dim,
            calibration_sample_size: 256,
            vector_backend: VectorBackendKind::Hnsw,
            // retrieve_semantic never consults the concept graph (its only
            // caller, retrieve_related, is unrouted); building it would cost
            // ~1.5 GB RSS for zero effect on this measurement.
            concept_graph_enabled: false,
        };
        let memory = AgentMemory::new(config, embedder).await?;

        let df = document_frequencies(&items);
        let step = (n / 200).max(1);
        let mut examined = 0usize;
        let mut shared_total = 0usize;
        let mut shared_hits = 0usize;
        for i in (0..n).step_by(step) {
            let it = &items[i];
            let mine: HashSet<&str> = it
                .metadata
                .tags
                .iter()
                .map(|s| s.as_str())
                .filter(|t| !is_trivial_tag(t))
                .collect();
            if mine.is_empty() {
                continue; // item carries no label to test against
            }
            let terms = rarest_terms(it, &df, 2);
            if terms.is_empty() {
                continue;
            }
            examined += 1;
            let res = memory
                .retrieve_semantic(None, &terms.join(" "), k)
                .await
                .unwrap_or_default();
            for (r, _score) in &res {
                if r.key == it.key {
                    continue;
                }
                shared_total += 1;
                if r.metadata.tags.iter().any(|t| mine.contains(t.as_str())) {
                    shared_hits += 1;
                }
            }
        }
        Ok::<_, anyhow::Error>((examined, shared_total, shared_hits))
    })?;

    println!("-- proposed precision measure, measured --");
    println!("sampled_items_with_a_label\t{examined}");
    println!("results_examined\t{shared_total}");
    println!("results_sharing_a_tag\t{shared_hits}");
    let share_rate = if shared_total > 0 {
        shared_hits as f64 / shared_total as f64
    } else {
        0.0
    };
    println!("share_rate\t{share_rate:.4}");

    // ---- THE NULL MODEL: what would RANDOM selection score? ----------------
    // 35% sounds like signal until you ask what chance alone gives. For an item
    // whose non-trivial tags have document frequencies d1..dk, the probability
    // that a RANDOMLY chosen other item shares at least one is approximately
    //   1 - prod_i (1 - di/N)
    // If the measured rate is not clearly above this, the measure carries no
    // signal — and reporting 35% as a result would be manufacturing confidence.
    // (The most-shared tags here are corpus-wide labels: `pidag` alone is on
    // 415 of 1190 items, so sharing it is close to meaningless.)
    let nf = n as f64;
    let mut null_total = 0.0f64;
    let mut null_n = 0usize;
    for i in (0..n).step_by((n / 200).max(1)) {
        let it = &items[i];
        let mine: Vec<&str> = it
            .metadata
            .tags
            .iter()
            .map(|s| s.as_str())
            .filter(|t| !is_trivial_tag(t))
            .collect();
        if mine.is_empty() {
            continue;
        }
        let mut p_none = 1.0f64;
        for t in &mine {
            let df = *tag_items.get(*t).unwrap_or(&0) as f64;
            p_none *= 1.0 - (df / nf);
        }
        null_total += 1.0 - p_none;
        null_n += 1;
    }
    let null_rate = if null_n > 0 {
        null_total / null_n as f64
    } else {
        0.0
    };
    println!("null_model_rate\t{null_rate:.4}");
    println!(
        "verdict\t{}",
        if shared_total == 0 {
            "no data"
        } else if share_rate > null_rate * 1.5 {
            "ABOVE CHANCE — the measure may carry signal"
        } else {
            "AT OR NEAR CHANCE — shared tags are corpus-wide labels, not relevance; the measure does NOT work"
        }
    );
    Ok(())
}
