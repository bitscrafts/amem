//! The graded-answer eval: does adding graph context IMPROVE an answer?
//!
//! ## Why this exists, and why G4 was not enough
//!
//! G4 showed the graph HOLDS information retrieval alone lacks (71.1% of returned
//! relations are cross-item, against a pre-registered 25% bar). That is a
//! necessary condition and explicitly not a sufficient one: holding new
//! information is not the same as improving an answer. This is the sufficient
//! test.
//!
//! ## The protocol, fixed before the run
//!
//! 1. **Question set, generated from the corpus and FROZEN.** For a sample of
//!    items, a question is built from that item's own text by an LLM — but the
//!    question must be answerable ONLY from that item, and it must NOT contain
//!    the item's distinctive wording, or the retrieval test becomes a substring
//!    test. The questions are written to a file and reused for every arm, so all
//!    arms answer the identical questions.
//!
//! 2. **Retrieval.** BM25 (the production fulltext index) returns top-k for each
//!    question. The gold item is the item the question came from.
//!
//! 3. **Two arms, identical questions, identical retrieved items:**
//!    - `base`  : the retrieved items' text.
//!    - `graph` : the same items PLUS entity-graph context for the question.
//!
//!    Both arms get the SAME retrieved items, so the ONLY difference is the
//!    context. This is the pairing discipline the lexical lane's measurement
//!    lacked (it compared different populations) and had to be fixed for.
//!
//! 4. **Judging.** A judge model sees the question, the candidate answer, and the
//!    gold content, and returns a score 0-10 with a one-line reason. Judging is
//!    BLIND to which arm produced the answer: the two arms are presented as
//!    "answer A" / "answer B" with the mapping shuffled deterministically and
//!    recorded only after the scores are in. Order effects are cancelled by
//!    swapping which arm is "A" on alternating questions.
//!
//! ## The pre-registered gate
//!
//!   **G5: mean(score_graph) - mean(score_base) >= +0.5 points on a 0-10 scale**,
//!   with the win/loss count reported. A gain smaller than half a point on a
//!   0-10 scale is not worth a per-query LLM call plus the graph's storage.
//!
//! If G5 fails, the honest conclusion is that the graph holds new information
//! (per G4) but that the context does not improve ANSWERS — and the recommendation
//! becomes NOT to wire it into the query path.
//!
//! Usage:
//!   entity_grade <data_dir> <questions.jsonl> [n] [--dry]
//!   entity_grade <data_dir> <questions.jsonl> [n] --dump-inputs <out.jsonl>
//!   entity_grade <data_dir> <questions.jsonl> [n] --ingest-scores <scores.jsonl>
//!   entity_grade <data_dir> <queries.jsonl> 0 --relation-share <out.tsv>
//!
//! `--dry` does everything except call the judges: it reports the question set,
//! the retrieval hit rate on gold, and the context sizes, so the harness can be
//! sanity-checked without spending a judge call. The judge cost is the only part
//! that cannot be inspected for free, so it is separated.
//!
//! `--dump-inputs` (spec-13 R4) writes the exact materials each arm would
//! receive, per question, with zero judge calls -- so an external judge (the
//! Claude Code CLI, when the usual provider is out of quota) can be driven
//! from a file instead of this binary calling a client directly.
//!
//! `--ingest-scores` (spec-13 R4) reads back `{"id","base","graph","swap"}`
//! lines produced by that external judge, resolves them through `swap`
//! (`agent_memory_core::grade_gate`), and prints the population table, the
//! CONFOUNDED (all-judged) block, and the CLEAN gate with its verdict -- the
//! same numbers the FULL run would have printed, computed in the one tested
//! place the gate arithmetic lives.

include!("entity_grade/setup.rs");
include!("entity_grade/tail.rs");

fn main() {
    let CliArgs {
        dir,
        qfile,
        n,
        dry,
        dump_inputs_path,
        ingest_scores_path,
        graph_arm,
    } = parse_cli();
    let top_k: usize = 5;

    println!("=============== GRADED-ANSWER EVAL (G5) ===============");
    println!("  store     : {dir}");
    println!("  questions : {qfile}");
    println!("  top_k     : {top_k}");
    println!("  graph_arm : {}", graph_arm.label());
    println!("  gate      : G5 = mean(graph) - mean(base) >= +{G5_MIN_GAIN} on a 0-10 scale");
    println!(
        "  mode      : {}",
        if dry { "DRY (no judge calls)" } else { "FULL" }
    );

    // ---- load questions ----------------------------------------------------
    let qtext = match std::fs::read_to_string(&qfile) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("FATAL: cannot read questions: {e}");
            std::process::exit(2);
        }
    };
    let questions: Vec<Question> = qtext
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    if questions.is_empty() {
        eprintln!("FATAL: no questions parsed from {qfile}");
        std::process::exit(2);
    }
    println!("\n  questions loaded: {}", questions.len());

    // ---- corpus + index ----------------------------------------------------
    let items = load_corpus(&std::path::PathBuf::from(&dir));
    let by_key: HashMap<String, &agent_memory_core::types::MemoryItem> =
        items.iter().map(|i| (i.key.clone(), i)).collect();
    println!("  corpus items    : {}", items.len());

    let tmp = std::env::temp_dir().join(format!("eval-ft-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let index = FulltextIndex::open_or_create(&tmp).expect("fulltext index");
    for it in &items {
        let _ = index.index_item(&it.key, &it.content, &it.metadata.tags);
    }
    index.commit().expect("commit");

    // ---- graph -------------------------------------------------------------
    let store = RedbStore::open(std::path::Path::new(&dir)).expect("store");
    let (entities, relations) = store.dump_entity_graph().expect("graph");
    println!(
        "  graph           : {} entities, {} relations",
        entities.len(),
        relations.len()
    );
    let by_entity: HashMap<String, &EntityRecord> =
        entities.iter().map(|e| (normalise(&e.name), e)).collect();
    let _ = by_entity;

    // An item is COVERED when at least one entity is attached to it in the
    // materialised graph (ENTITY_BY_ITEM). Computed straight from the dumped
    // entity records, which each carry the item keys they were extracted from.
    let covered_items: std::collections::HashSet<&str> = entities
        .iter()
        .flat_map(|e| e.items.iter().map(|s| s.as_str()))
        .collect();

    // ---- run each question through both arms -------------------------------
    let mut rows: Vec<Row> = Vec::new();
    let mut no_retrieval = 0usize;

    for q in questions.iter().take(n) {
        let hits = index.search(&q.question, top_k).unwrap_or_default();
        let gold_rank = hits.iter().position(|(k, _)| *k == q.gold_key);
        if gold_rank.is_none() {
            no_retrieval += 1;
        }

        // The retrieved items' text -- the base material, identical in both arms.
        let mut base = String::new();
        for (k, score) in &hits {
            if let Some(it) = by_key.get(k) {
                base.push_str(&format!(
                    "\n[item {k} score={score:.2}]\n{}\n",
                    trunc(&it.content, 1200)
                ));
            }
        }

        let ctx = context_for_query(&q.question, &entities, &relations, ReaderConfig::default());
        let rendered = ctx.render();

        rows.push(Row {
            gold_rank,
            graph_covered: covered_items.contains(q.gold_key.as_str()),
            base_len: base.chars().count(),
            graph_len: base.chars().count() + rendered.chars().count(),
            ctx_entities: ctx.entities.len(),
            ctx_relations: ctx.relations.len(),
        });
    }

    let (ranked, total) = harness_sanity(&rows, no_retrieval, top_k);

    population_table(&rows, ranked, top_k);
    // CLEAN per question: gold retrieved in top-k AND graph-covered, keyed by
    // the same 0-based index both `--dump-inputs` and `--ingest-scores` use as
    // `id`. Computed here (zero judge calls) so all three modes -- FULL,
    // dump-inputs, ingest-scores -- agree on which questions are CLEAN.
    let is_clean_map: HashMap<usize, bool> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| (i, r.gold_rank.is_some() && r.graph_covered))
        .collect();

    let ctx = RetrievalContext {
        top_k,
        index: &index,
        items_by_key: &by_key,
        entities: &entities,
        relations: &relations,
        covered_items: &covered_items,
    };

    if let Some(path) = dump_inputs_path {
        run_dump_inputs(&path, &questions, n, &ctx, graph_arm);
        return;
    }

    if let Some(path) = ingest_scores_path {
        let rc = run_ingest_scores(&path, &is_clean_map);
        std::process::exit(rc);
    }

    if dry {
        println!("\n  DRY RUN -- stopping before judge calls.");
        println!("  Answering the judged question needs an LLM judge; rerun without --dry,");
        println!("  which will call the judge twice per question.");
        return;
    }

    // ---- the judged comparison --------------------------------------------
    let mut cfg = LlmConfig {
        base_url: std::env::var("SPIKE_BASE_URL").unwrap_or_else(|_| "https://ollama.com".into()),
        model: std::env::var("JUDGE_MODEL").unwrap_or_else(|_| "glm-5.2".into()),
        api_key: None,
        api: LlmApi::Openai,
        timeout_secs: 600,
        max_retries: 2,
        max_concurrent: 2,
        num_predict: 8192, // must exceed a thinking judge's reasoning length
        think: None,
    };
    cfg.apply_env_overrides();
    if !cfg.has_api_key() {
        eprintln!("FATAL: no key in AGENT_MEMORY_LLM_API_KEY");
        std::process::exit(2);
    }

    // The resolved judge configuration, printed BEFORE any judge call so a
    // run's provider is visible in its own artifact. Host only -- the key
    // itself must never reach a log line or a report.
    println!("\n  --- judge configuration (resolved, before any judge call) ---");
    println!("    host  : {}", host_only(&cfg.base_url));
    println!("    model : {}", cfg.model);
    println!("    top_k : {top_k}");

    let client = OllamaClient::new(cfg).expect("llm");
    let rt = tokio::runtime::Runtime::new().expect("rt");

    let mut base_scores: Vec<f64> = Vec::new();
    let mut graph_scores: Vec<f64> = Vec::new();
    let mut graph_wins = 0usize;
    let mut base_wins = 0usize;
    let mut ties = 0usize;

    let mut clean_base_scores: Vec<f64> = Vec::new();
    let mut clean_graph_scores: Vec<f64> = Vec::new();
    let mut clean_graph_wins = 0usize;
    let mut clean_base_wins = 0usize;
    let mut clean_ties = 0usize;

    for (i, q) in questions.iter().take(n).enumerate() {
        // Built by the SAME function `--dump-inputs` uses, so the FULL run and
        // the dumped materials are provably identical, not just promised to be.
        let Some(m) = grade_gate::build_question_materials(i, &q.question, &q.gold_key, &ctx)
        else {
            continue;
        };
        let base_material = m.base_material.clone();
        let graph_material = m.graph_material.clone();

        // ANSWER each arm with the same model, then judge. Answering and judging
        // share the model only because this is a local evaluation; the judge
        // never sees which arm an answer came from.
        let answer = |material: &str| -> String {
            let sys = "You answer a question using ONLY the supplied material. \
                       Be specific and cite item keys when you use them. If the \
                       material does not contain the answer, say so.";
            let user = format!("QUESTION: {}\n\nMATERIAL:\n{}", q.question, material);
            rt.block_on(client.complete(sys, &user)).unwrap_or_default()
        };
        let a_base = answer(&base_material);
        let a_graph = answer(&graph_material);

        // Blind judging with the order swapped on alternate questions, so an
        // ordering bias cancels across the set instead of favouring one arm.
        let swap = i % 2 == 1;
        let (first, second) = if swap {
            (("B", &a_graph), ("A", &a_base))
        } else {
            (("A", &a_base), ("B", &a_graph))
        };
        let judge_sys = "You are a strict evaluator. Score each answer 0-10 for \
                         correctness against the reference. Output ONLY JSON: \
                         {\"A\": <0-10>, \"B\": <0-10>}.";
        let judge_user = format!(
            "QUESTION: {}\n\nREFERENCE (the source item):\n{}\n\nANSWER A:\n{}\n\nANSWER B:\n{}",
            q.question,
            m.gold,
            trunc(first.1, 1500),
            trunc(second.1, 1500)
        );
        let v = rt
            .block_on(client.complete_json(judge_sys, &judge_user))
            .ok()
            .flatten();
        let sa = v
            .as_ref()
            .and_then(|v| v.get("A"))
            .and_then(|x| x.as_f64())
            .unwrap_or(f64::NAN);
        let sb = v
            .as_ref()
            .and_then(|v| v.get("B"))
            .and_then(|x| x.as_f64())
            .unwrap_or(f64::NAN);

        // Map back through the swap.
        let (s_base, s_graph) = if swap { (sb, sa) } else { (sa, sb) };
        if s_base.is_nan() || s_graph.is_nan() {
            println!("  [{}/{}] judge returned no scores; skipped", i + 1, total);
            continue;
        }
        base_scores.push(s_base);
        graph_scores.push(s_graph);
        if s_graph > s_base {
            graph_wins += 1;
        } else if s_base > s_graph {
            base_wins += 1;
        } else {
            ties += 1;
        }
        if is_clean_map.get(&i).copied().unwrap_or(false) {
            clean_base_scores.push(s_base);
            clean_graph_scores.push(s_graph);
            if s_graph > s_base {
                clean_graph_wins += 1;
            } else if s_base > s_graph {
                clean_base_wins += 1;
            } else {
                clean_ties += 1;
            }
        }
        println!(
            "  [{}/{}] base={s_base:.1} graph={s_graph:.1}  delta={:+.1}{}{}",
            i + 1,
            total,
            s_graph - s_base,
            if swap { " (order swapped)" } else { "" },
            if is_clean_map.get(&i).copied().unwrap_or(false) {
                ""
            } else {
                " (confounded: not CLEAN)"
            }
        );
    }

    let judged = base_scores.len();
    if judged == 0 {
        eprintln!("\nFATAL: no judged questions; cannot compute the gate");
        std::process::exit(1);
    }
    let mean_base = base_scores.iter().sum::<f64>() / judged as f64;
    let mean_graph = graph_scores.iter().sum::<f64>() / judged as f64;
    let gain = mean_graph - mean_base;

    println!("\n  === G5 (ALL JUDGED -- CONFOUNDED, includes non-CLEAN questions) ===");
    println!("    judged questions : {judged}");
    println!("    mean(base)       : {mean_base:.2}");
    println!("    mean(graph)      : {mean_graph:.2}");
    println!("    GAIN             : {gain:+.2}");
    println!("    win/loss/tie     : {graph_wins}/{base_wins}/{ties}");
    println!(
        "    this number includes questions whose gold item was not retrieved in\n\
         \x20   top-{top_k} and/or had no graph coverage -- the graph could not possibly\n\
         \x20   have helped those. It is reported for transparency only; it is NOT the gate."
    );

    let clean_judged = clean_base_scores.len();
    println!("\n  === G5 (CLEAN -- the gate) ===");
    if clean_judged == 0 {
        println!("    clean judged questions : 0");
        println!(
            "    VERDICT                : FAIL -- no CLEAN questions were judged; the gate cannot be computed"
        );
    } else {
        let clean_mean_base = clean_base_scores.iter().sum::<f64>() / clean_judged as f64;
        let clean_mean_graph = clean_graph_scores.iter().sum::<f64>() / clean_judged as f64;
        let clean_gain = clean_mean_graph - clean_mean_base;
        println!("    clean judged questions : {clean_judged}");
        println!("    mean(base)             : {clean_mean_base:.2}");
        println!("    mean(graph)            : {clean_mean_graph:.2}");
        println!("    GAIN                   : {clean_gain:+.2}");
        println!("    bar                    : >= +{G5_MIN_GAIN}");
        println!("    win/loss/tie           : {clean_graph_wins}/{clean_base_wins}/{clean_ties}");
        println!(
            "    VERDICT                : {}",
            if clean_gain >= G5_MIN_GAIN {
                "PASS -- the context improves answers by the pre-registered margin"
            } else if clean_gain > 0.0 {
                "FAIL -- the context helps slightly, but below the bar where it is worth the cost"
            } else if clean_gain == 0.0 {
                "FAIL -- no measured difference"
            } else {
                "FAIL -- the context makes answers WORSE"
            }
        );
    }
    println!("\n  NOTE: a FAIL here does not contradict G4. G4 measured whether the");
    println!("  graph HOLDS new information (it does, 71.1%). G5 measures whether");
    println!("  ADDING it improves an answer. Both can be true, and that outcome");
    println!("  means: do not wire it into the query path.");
}
