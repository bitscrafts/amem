//! Generate a FROZEN question set for the graded-answer eval.
//!
//! The eval needs questions that are answerable from ONE item, written in words
//! that item does not use — otherwise BM25 trivially retrieves the source and the
//! retrieval test is a substring test. An LLM writes them from the item's content
//! with an instruction to paraphrase.
//!
//! The output is a JSONL file, written ONCE and reused by every arm, so all arms
//! answer identical questions. Generation is recorded separately from evaluation
//! for exactly that reason.
//!
//! Usage:
//!   entity_questions <data_dir> <out.jsonl> [count] [--seed N]
//!
//! Sampling is deterministic: items are sorted by key and taken every Nth, so a
//! re-run produces the same set rather than a different one.

use std::io::Write;

use agent_memory_core::graph_lane::load_corpus;
use agent_memory_core::llm::{LlmApi, LlmConfig, OllamaClient};

#[derive(Debug, serde::Serialize)]
struct Question {
    gold_key: String,
    question: String,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = args
        .first()
        .cloned()
        .unwrap_or_else(|| "/projects/_tmp/c48-corpus".into());
    let out = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| "/projects/_tmp/eval-questions.jsonl".into());
    let count: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(50);

    let mut cfg = LlmConfig {
        base_url: std::env::var("SPIKE_BASE_URL").unwrap_or_else(|_| "https://ollama.com".into()),
        model: std::env::var("GEN_MODEL").unwrap_or_else(|_| "glm-5.2".into()),
        api_key: None,
        api: LlmApi::Openai,
        timeout_secs: 600,
        max_retries: 2,
        max_concurrent: 1,
        num_predict: 8192,
        think: None,
    };
    cfg.apply_env_overrides();
    if !cfg.has_api_key() {
        eprintln!("FATAL: no key in AGENT_MEMORY_LLM_API_KEY");
        std::process::exit(2);
    }
    let client = OllamaClient::new(cfg).expect("llm");
    let rt = tokio::runtime::Runtime::new().expect("rt");

    let mut items = load_corpus(&std::path::PathBuf::from(&dir));
    // Deterministic sample: sort by key, then stride. Content-heavy activity
    // ledgers make poor questions, so items shorter than 200 chars are skipped.
    items.sort_by(|a, b| a.key.cmp(&b.key));
    items.retain(|i| i.content.chars().count() >= 200);
    let stride = (items.len() / count.max(1)).max(1);
    let sample: Vec<_> = items.iter().step_by(stride).take(count).collect();

    println!("=============== QUESTION GENERATION ===============");
    println!("  store   : {dir}");
    println!("  out     : {out}");
    println!("  corpus  : {} items >=200 chars", items.len());
    println!(
        "  sampling: every {stride}th by sorted key -> {} items",
        sample.len()
    );

    let mut file = std::fs::File::create(&out).expect("create out");
    let mut written = 0usize;

    for (i, it) in sample.iter().enumerate() {
        let sys = "You write exam questions. Given source material, write ONE question \
                   that is fully answerable from it, and that a reader could answer \
                   WITHOUT having seen the material.";
        let user = format!(
            "Write one specific question answerable from the material below.\n\
             RULES:\n\
             - Do NOT reuse distinctive phrases from the material; paraphrase.\n\
             - Name the concrete subject (tool, project, metric, decision) so the \
               question is searchable.\n\
             - The question must have a factual answer in the material.\n\
             - Output the question text ONLY, no preamble, no quotes.\n\n\
             MATERIAL:\n{}",
            trunc(&it.content, 2500)
        );
        let q = match rt.block_on(client.complete(sys, &user)) {
            Ok(t) => t.trim().trim_matches('"').to_string(),
            Err(e) => {
                println!("  [{}/{}] LLM error: {e}", i + 1, sample.len());
                continue;
            }
        };
        if q.chars().count() < 15 || q.contains("MATERIAL") {
            println!("  [{}/{}] discarded a non-question", i + 1, sample.len());
            continue;
        }
        let rec = Question {
            gold_key: it.key.clone(),
            question: q.clone(),
        };
        if let Ok(line) = serde_json::to_string(&rec) {
            let _ = writeln!(file, "{line}");
            written += 1;
        }
        println!(
            "  [{}/{}] {} -> {}",
            i + 1,
            sample.len(),
            it.key,
            trunc(&q, 90)
        );
    }
    let _ = file.flush();
    println!("\n  wrote {written} questions to {out}");
    println!("  (frozen: the eval reuses this exact file for every arm)");
}

fn trunc(s: &str, n: usize) -> String {
    let t: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        format!("{t}...")
    } else {
        t
    }
}
