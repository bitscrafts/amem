//! Full-corpus entity extraction, RESUMABLE.
//!
//! Writes one JSON line per item to a cache file, so a re-run never repeats work
//! and an interrupted run continues where it stopped. This is the step that turns
//! "proven on 12 items" into "the corpus is extracted".
//!
//! Usage:
//!   entity_extract_corpus <data_dir> [cache.jsonl] [concurrency] [limit] [summary_only]
//!
//! Read-only with respect to amem: it loads a store COPY and writes nothing but
//! the cache file. No production code path is touched.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use agent_memory_core::entity_graph_io::{
    EXTRACTION_ENTITY_TYPES as ENTITY_TYPES, EXTRACTION_MAX_CHARS as MAX_CHARS,
    EXTRACTION_SYSTEM_MESSAGE, build_dump_record, ok_keys, pending_items, truncate_for_extraction,
};
use agent_memory_core::graph_lane::load_corpus;
use agent_memory_core::llm::{LlmApi, LlmConfig, OllamaClient};
use graphrag_core::entity::prompts::{EntityData, PromptBuilder, RelationshipData};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct Rec {
    key: String,
    #[serde(default)]
    entities: Vec<EntityData>,
    #[serde(default)]
    relationships: Vec<RelationshipData>,
    #[serde(default)]
    truncated: bool,
    /// `Some` when extraction failed; the item is retried on a later pass.
    #[serde(default)]
    error: Option<String>,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = args
        .first()
        .cloned()
        .unwrap_or_else(|| "/projects/_tmp/c48-corpus".into());
    let cache = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| "/projects/_tmp/entity-cache.jsonl".into());

    // R1 (spec-13): `<data_dir> <cache.jsonl> dump <out.jsonl> [limit]` -- zero
    // LLM calls, no API key required. Checked BEFORE the run mode's numeric
    // `concurrency` parse so the run mode's own argument handling is untouched.
    if args.get(2).map(|s| s == "dump").unwrap_or(false) {
        let out_path = args.get(3).cloned().unwrap_or_else(|| {
            eprintln!("FATAL: dump mode needs <out.jsonl> (arg 4)");
            std::process::exit(2);
        });
        let dump_limit: usize = args
            .get(4)
            .and_then(|s| s.parse().ok())
            .unwrap_or(usize::MAX);
        run_dump(&dir, &cache, &out_path, dump_limit);
        return;
    }

    let concurrency: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(4);
    let limit: usize = args
        .get(3)
        .and_then(|s| s.parse().ok())
        .unwrap_or(usize::MAX);
    let summary_only = args.get(4).map(|s| s == "summary").unwrap_or(false);

    // --- resume state: every key already extracted successfully is skipped ---
    let (done, prev_ok, prev_err) = read_cache(&cache);
    if summary_only {
        summarize(&cache);
        return;
    }

    let items = load_corpus(&std::path::PathBuf::from(&dir));
    let pending: Vec<_> = items
        .iter()
        .filter(|i| !done.contains(&i.key))
        .take(limit)
        .cloned()
        .collect();

    println!("=============== FULL-CORPUS ENTITY EXTRACTION ===============");
    println!("  corpus        : {} items ({dir})", items.len());
    println!(
        "  already cached: {} items ({prev_ok} ok, {prev_err} with errors)",
        done.len()
    );
    println!("  pending       : {} items", pending.len());
    println!("  concurrency   : {concurrency}");
    println!("  cache         : {cache}");
    if pending.is_empty() {
        println!("\n  nothing to do -- run with `summary` to aggregate the cache.");
        summarize(&cache);
        return;
    }

    // --- LLM client: ollama CLOUD, key from the environment only ---
    let mut cfg = LlmConfig {
        // BARE host: the client appends "/v1/chat/completions" itself.
        base_url: std::env::var("SPIKE_BASE_URL").unwrap_or_else(|_| "https://ollama.com".into()),
        model: std::env::var("SPIKE_MODEL").unwrap_or_else(|_| "glm-5.2".into()),
        api_key: None,
        api: LlmApi::Openai,
        timeout_secs: 600,
        max_retries: 3,
        max_concurrent: concurrency,
        // Must exceed the model's chain-of-thought length: at 2048 a thinking
        // model spent its whole budget on reasoning and returned nothing.
        num_predict: 8192,
        think: None,
    };
    cfg.apply_env_overrides();
    if !cfg.has_api_key() {
        eprintln!("FATAL: no key in AGENT_MEMORY_LLM_API_KEY -- cloud calls would 401");
        std::process::exit(2);
    }
    // Print the redacted summary BEFORE moving cfg into the client.
    println!("  llm           : {}", cfg.redacted_summary());
    let client = Arc::new(OllamaClient::new(cfg).expect("llm client"));
    let builder = Arc::new(PromptBuilder::new(
        ENTITY_TYPES.iter().map(|s| s.to_string()).collect(),
    ));

    let queue = Arc::new(Mutex::new(VecDeque::from(pending)));
    let out = Arc::new(Mutex::new(
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&cache)
            .expect("open cache"),
    ));
    let n_ok = Arc::new(AtomicUsize::new(0));
    let n_err = Arc::new(AtomicUsize::new(0));
    let n_done = Arc::new(AtomicUsize::new(0));
    let t0 = std::time::Instant::now();

    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    let total = {
        let q = queue.lock().unwrap();
        q.len()
    };

    rt.block_on(async {
        let mut handles = Vec::new();
        for _ in 0..concurrency {
            let (q, c, b, o, ok, err, dn) = (
                queue.clone(),
                client.clone(),
                builder.clone(),
                out.clone(),
                n_ok.clone(),
                n_err.clone(),
                n_done.clone(),
            );
            handles.push(tokio::spawn(async move {
                loop {
                    let item = {
                        let mut g = q.lock().unwrap();
                        match g.pop_front() {
                            Some(i) => i,
                            None => break,
                        }
                    };
                    let (body, truncated) = truncate_for_extraction(&item.content, MAX_CHARS);
                    let prompt = b.build_extraction_prompt(&body);
                    let system = EXTRACTION_SYSTEM_MESSAGE;

                    let rec = match c.complete_json(system, &prompt).await {
                        Ok(Some(v)) => match serde_json::from_value::<ParsedOut>(v) {
                            Ok(p) => {
                                ok.fetch_add(1, Ordering::Relaxed);
                                Rec {
                                    key: item.key.clone(),
                                    entities: p.entities,
                                    relationships: p.relationships,
                                    truncated,
                                    error: None,
                                }
                            }
                            Err(e) => {
                                err.fetch_add(1, Ordering::Relaxed);
                                Rec {
                                    key: item.key.clone(),
                                    error: Some(format!("schema: {e}")),
                                    ..Default::default()
                                }
                            }
                        },
                        Ok(None) => {
                            err.fetch_add(1, Ordering::Relaxed);
                            Rec {
                                key: item.key.clone(),
                                error: Some("no JSON (repair+retry exhausted)".into()),
                                ..Default::default()
                            }
                        }
                        Err(e) => {
                            err.fetch_add(1, Ordering::Relaxed);
                            Rec {
                                key: item.key.clone(),
                                error: Some(format!("llm: {e}")),
                                ..Default::default()
                            }
                        }
                    };

                    // Append and flush immediately: an interrupted run keeps its work.
                    if let Ok(line) = serde_json::to_string(&rec) {
                        let mut g = o.lock().unwrap();
                        let _ = writeln!(g, "{line}");
                        let _ = g.flush();
                    }
                    let d = dn.fetch_add(1, Ordering::Relaxed) + 1;
                    if d % 10 == 0 || d == total {
                        let el = t0.elapsed().as_secs_f64();
                        println!(
                            "  [{d}/{total}] ok={} err={} elapsed={:.0}s ({:.1}s/item, eta {:.0}m)",
                            ok.load(Ordering::Relaxed),
                            err.load(Ordering::Relaxed),
                            el,
                            el / d as f64,
                            (total - d) as f64 * (el / d as f64) / 60.0
                        );
                    }
                }
            }));
        }
        for h in handles {
            let _ = h.await;
        }
    });

    let el = t0.elapsed().as_secs_f64();
    println!("\n=============== RUN COMPLETE ===============");
    println!(
        "  processed : {total} in {:.0}s ({:.1}s/item)",
        el,
        el / total.max(1) as f64
    );
    println!("  ok        : {}", n_ok.load(Ordering::Relaxed));
    println!("  errors    : {}", n_err.load(Ordering::Relaxed));
    let _ = (prev_ok, prev_err);
    summarize(&cache);
}

/// R1 (spec-13): write the exact prompts the run mode would have sent for
/// every pending item, with ZERO LLM calls -- no client is even constructed.
fn run_dump(dir: &str, cache: &str, out_path: &str, limit: usize) {
    let items = load_corpus(&std::path::PathBuf::from(dir));
    let done = ok_keys(std::path::Path::new(cache));
    let pending = pending_items(&items, &done, limit);

    let builder = PromptBuilder::new(ENTITY_TYPES.iter().map(|s| s.to_string()).collect());
    let mut out = std::fs::File::create(out_path).expect("create dump output");
    for item in &pending {
        let rec = build_dump_record(&builder, &item.key, &item.content);
        let line = serde_json::to_string(&rec).expect("serialize dump record");
        writeln!(out, "{line}").expect("write dump line");
    }
    out.flush().expect("flush dump output");

    println!("pending\t{}", pending.len());
    println!("dumped\t{}", pending.len());
    println!("out\t{out_path}");
}

/// Minimal shape mirroring graphrag-core's `ExtractionOutput`.
#[derive(Debug, Deserialize)]
struct ParsedOut {
    #[serde(default)]
    entities: Vec<EntityData>,
    #[serde(default)]
    relationships: Vec<RelationshipData>,
}

/// Read the cache: returns (keys to SKIP, successes, errors).
///
/// Only keys that extracted SUCCESSFULLY go into the skip set. A record that
/// failed is deliberately left out, so re-running the extractor RETRIES it. The
/// first version inserted every key including errored ones, which made a
/// transient failure permanent — the opposite of resumable. Errors are counted
/// and reported, never silently absorbed.
fn read_cache(path: &str) -> (HashSet<String>, usize, usize) {
    let mut skip = HashSet::new();
    let (mut ok, mut err) = (0usize, 0usize);
    let f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return (skip, 0, 0),
    };
    for line in BufReader::new(f).lines().map_while(Result::ok) {
        if let Ok(r) = serde_json::from_str::<Rec>(&line) {
            if r.error.is_some() {
                // Retry this one on the next run: do NOT add to `skip`.
                err += 1;
            } else {
                skip.insert(r.key);
                ok += 1;
            }
        }
    }
    (skip, ok, err)
}

/// Aggregate the cache into the visible artifact: the graph itself.
fn summarize(path: &str) {
    let f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => {
            println!("  cannot read cache: {e}");
            return;
        }
    };
    let (mut items, mut e_total, mut r_total) = (0usize, 0usize, 0usize);
    let mut by_type: HashMap<String, usize> = HashMap::new();
    let mut degree: HashMap<String, usize> = HashMap::new();
    let mut desc: HashMap<String, (String, String)> = HashMap::new();
    let mut rel_sample: Vec<String> = Vec::new();

    for line in BufReader::new(f).lines().map_while(Result::ok) {
        let r: Rec = match serde_json::from_str(&line) {
            Ok(r) => r,
            Err(_) => continue,
        };
        if r.error.is_some() {
            continue;
        }
        items += 1;
        e_total += r.entities.len();
        r_total += r.relationships.len();
        for e in &r.entities {
            *by_type.entry(e.entity_type.clone()).or_default() += 1;
            desc.entry(e.name.clone())
                .or_insert((e.entity_type.clone(), e.description.clone()));
        }
        for rel in &r.relationships {
            *degree.entry(rel.source.clone()).or_default() += 1;
            *degree.entry(rel.target.clone()).or_default() += 1;
            if rel_sample.len() < 15 {
                rel_sample.push(format!(
                    "{} -> {} ({:.2}): {}",
                    rel.source,
                    rel.target,
                    rel.strength,
                    trunc(&rel.description, 80)
                ));
            }
        }
    }

    println!("\n=============== THE EXTRACTED GRAPH ===============");
    println!("  items extracted   : {items}");
    println!("  entities          : {e_total}");
    println!("  relationships     : {r_total}");
    println!("  distinct entities : {}", desc.len());
    if items > 0 {
        println!(
            "  avg per item      : {:.1} entities, {:.1} relations",
            e_total as f64 / items as f64,
            r_total as f64 / items as f64
        );
    }
    println!("\n  --- entity types ---");
    let mut bt: Vec<_> = by_type.iter().collect();
    bt.sort_by(|a, b| b.1.cmp(a.1));
    for (t, n) in bt.iter().take(12) {
        println!("    {t:<14} {n}");
    }
    println!("\n  --- most CONNECTED entities (highest degree) ---");
    let mut dg: Vec<_> = degree.iter().collect();
    dg.sort_by(|a, b| b.1.cmp(a.1));
    for (n, d) in dg.iter().take(20) {
        let (ty, de) = desc.get(*n).cloned().unwrap_or(("?".into(), String::new()));
        println!("    [{ty}] {n} — degree {d}");
        if !de.is_empty() {
            println!("        {}", trunc(&de, 110));
        }
    }
    println!("\n  --- sample relationships ---");
    for r in rel_sample.iter().take(12) {
        println!("    {r}");
    }
}

fn trunc(s: &str, n: usize) -> String {
    let t: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        format!("{t}...")
    } else {
        t
    }
}
