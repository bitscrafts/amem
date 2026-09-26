//! Entity-extraction spike, step 1: does graphrag-core's GraphRAG extraction
//! prompt produce USEFUL entities on OUR corpus, called through OUR LLM client?
//!
//! Read-only: loads a store COPY and prints. No writes, no production change.
//! Run: cargo run --release --offline --example entity_spike -p agent-memory-core -- <data_dir> [n_items]

use agent_memory_core::graph_lane::load_corpus;
use agent_memory_core::llm::{LlmApi, LlmConfig, OllamaClient};
use graphrag_core::entity::prompts::{EntityData, PromptBuilder, RelationshipData};

/// The entity types worth extracting from an agent-memory corpus: this is the
/// knob that decides whether the output is useful, so it is a tight, deliberate
/// list rather than GraphRAG's default [organization, person, geo, event].
const ENTITY_TYPES: &[&str] = &[
    "CONCEPT",
    "TOOL",
    "PROJECT",
    "TECHNOLOGY",
    "PERSON",
    "ORGANIZATION",
    "FILE",
    "METRIC",
];

/// Minimal shape we expect back, mirroring graphrag-core's `ExtractionOutput`.
#[derive(Debug, serde::Deserialize)]
struct Extracted {
    #[serde(default)]
    entities: Vec<EntityData>,
    #[serde(default)]
    relationships: Vec<RelationshipData>,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = args
        .first()
        .cloned()
        .unwrap_or_else(|| "/projects/_tmp/c48-corpus".to_string());
    let n: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(10);

    // --- load real items from a store COPY ---
    let items = load_corpus(&std::path::PathBuf::from(&dir));
    println!("corpus: {} items (from {})", items.len(), dir);

    // --- our LLM client, pointed at LOCAL ollama (no credentials needed) ---
    // OLLAMA CLOUD: OpenAI-compatible at https://ollama.com/v1.
    let mut cfg = LlmConfig {
        base_url: std::env::var("SPIKE_BASE_URL")
            .unwrap_or_else(|_| "https://ollama.com/v1".into()),
        model: std::env::var("SPIKE_MODEL").unwrap_or_else(|_| "glm-5.3-flash:cloud".into()),
        api_key: None,
        // NATIVE ollama dialect + think:false: the extraction prompt makes a
        // thinking model spend its whole budget on reasoning, leaving `content`
        // truncated or EMPTY (measured: reasoning 7874 chars, content 142, and
        // 3 of 12 items returned an empty body). Suppressing thought gives pure
        // JSON with zero reasoning tokens.
        api: LlmApi::Openai,
        timeout_secs: 600,
        max_retries: 2,
        max_concurrent: 1,
        num_predict: 8192,
        think: None,
    };
    // Reads AGENT_MEMORY_LLM_API_KEY (the var LlmConfig itself consults), so the
    // credential never appears in code, in the repository, or in this output.
    cfg.apply_env_overrides();
    if !cfg.has_api_key() {
        eprintln!("FATAL: no API key in AGENT_MEMORY_LLM_API_KEY -> cloud calls would 401");
        std::process::exit(2);
    }
    println!(
        "  llm: {} @ {} (api={:?}, key={})",
        cfg.model,
        cfg.base_url,
        cfg.api,
        cfg.redacted_summary()
    );
    let llm = match OllamaClient::new(cfg) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("FATAL: cannot build LLM client: {e}");
            std::process::exit(2);
        }
    };

    // --- the GraphRAG prompt builder, from graphrag-core (LLM-agnostic) ---
    let builder = PromptBuilder::new(ENTITY_TYPES.iter().map(|s| s.to_string()).collect());

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");

    let mut tot_e = 0usize;
    let mut tot_r = 0usize;
    let mut empty = 0usize;
    let mut parse_fail = 0usize;

    for (i, it) in items.iter().take(n).enumerate() {
        // Items can be large (activity ledgers etc). Cap what we send so the
        // spike stays inside a sane prompt budget; note the cap honestly.
        const MAX_CHARS: usize = 6000;
        let raw = &it.content;
        let body: String = if raw.chars().count() > MAX_CHARS {
            raw.chars().take(MAX_CHARS).collect()
        } else {
            raw.clone()
        };

        let prompt = builder.build_extraction_prompt(&body);

        // DEBUG (spike only): dump the exact body our client would send, so it can
        // be replayed with curl and the discrepancy localised.
        {
            let dump = serde_json::json!({
                "model": std::env::var("SPIKE_MODEL").unwrap_or_else(|_| "glm-5.3-flash:cloud".into()),
                "messages": [
                    { "role": "system", "content": "You are a precise information extraction engine. Return ONLY valid JSON matching the requested schema." },
                    { "role": "user", "content": prompt },
                ],
                "stream": false,
                "max_tokens": 2048,
                "response_format": { "type": "json_object" },
            });
            let _ = std::fs::write(
                format!("/projects/_tmp/req-body-{}.json", i + 1),
                serde_json::to_string(&dump).unwrap_or_default(),
            );
        }
        let system = "You are a precise information extraction engine. \
                      Return ONLY valid JSON matching the requested schema.";

        println!("\n=============== item {}/{} ===============", i + 1, n);
        println!("  key   : {}", it.key);
        println!(
            "  chars : {} (sent {}{})",
            raw.chars().count(),
            body.chars().count(),
            if body.chars().count() < raw.chars().count() {
                ", TRUNCATED"
            } else {
                ""
            }
        );

        // RAW call: complete() gives us the text so we can SEE why parsing fails.
        let resp = rt.block_on(llm.complete(system, &prompt));
        let value_opt: Option<serde_json::Value> = match &resp {
            Ok(text) => {
                println!("  raw len: {} chars", text.chars().count());
                println!("  RAW HEAD: {}", trunc(text, 400).replace('\n', " | "));
                // Tolerate markdown fences, leading prose, and truncation:
                // scan for the first balanced {...} object.
                match extract_balanced_json(text) {
                    Some(v) => Some(v),
                    None => {
                        println!("  PARSE: no balanced JSON object found");
                        None
                    }
                }
            }
            Err(_) => None,
        };
        match value_opt {
            Some(v) => match serde_json::from_value::<Extracted>(v.clone()) {
                Ok(parsed) => {
                    println!(
                        "  parsed: {} entities, {} relationships",
                        parsed.entities.len(),
                        parsed.relationships.len()
                    );
                    if parsed.entities.is_empty() {
                        empty += 1;
                    }
                    for e in parsed.entities.iter().take(8) {
                        println!(
                            "    - [{}] {} :: {}",
                            e.entity_type,
                            e.name,
                            trunc(&e.description, 90)
                        );
                    }
                    for r in parsed.relationships.iter().take(5) {
                        println!(
                            "    ~ {} -> {} (strength {:.2}): {}",
                            r.source,
                            r.target,
                            r.strength,
                            trunc(&r.description, 70)
                        );
                    }
                    tot_e += parsed.entities.len();
                    tot_r += parsed.relationships.len();
                }
                Err(e) => {
                    parse_fail += 1;
                    println!("  PARSE FAIL (schema mismatch): {e}");
                    println!("  raw: {}", trunc(&v.to_string(), 200));
                }
            },
            None => {
                parse_fail += 1;
                match &resp {
                    Err(e) => println!("  LLM ERROR: {e}"),
                    Ok(_) => println!("  NO PARSEABLE JSON in the response (see RAW HEAD above)"),
                }
            }
        }
    }

    println!("\n=============== SPIKE TOTALS ===============");
    println!("  items attempted   : {}", n.min(items.len()));
    println!("  entities          : {tot_e}");
    println!("  relationships     : {tot_r}");
    println!("  items with 0 ent  : {empty}");
    println!("  parse/LLM failures: {parse_fail}");
    if tot_e > 0 {
        println!(
            "  avg entities/item : {:.1}",
            tot_e as f64 / n.min(items.len()) as f64
        );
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

/// Scan for the first brace-balanced JSON object, ignoring braces inside strings.
/// Handles markdown fences and truncation gracefully.
fn extract_balanced_json(text: &str) -> Option<serde_json::Value> {
    let bytes: Vec<char> = text.chars().collect();
    let start = bytes.iter().position(|c| *c == '{')?;
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    for (i, c) in bytes.iter().enumerate().skip(start) {
        if in_str {
            if esc {
                esc = false;
            } else if *c == '\\' {
                esc = true;
            } else if *c == '"' {
                in_str = false;
            }
            continue;
        }
        match c {
            '"' => in_str = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    let candidate: String = bytes[start..=i].iter().collect();
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&candidate) {
                        return Some(v);
                    }
                    return None;
                }
            }
            _ => {}
        }
    }
    None
}
