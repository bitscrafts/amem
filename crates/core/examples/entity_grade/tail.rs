fn trunc(s: &str, n: usize) -> String {
    let t: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        format!("{t}...")
    } else {
        t
    }
}

/// R4: `--dump-inputs <out.jsonl>` -- one line per question, built by the
/// EXACT SAME function the FULL run uses. Zero judge calls; no client is even
/// constructed on this path.
fn run_dump_inputs(
    path: &str,
    questions: &[Question],
    n: usize,
    ctx: &RetrievalContext,
    graph_arm: GraphArm,
) {
    let mut out = std::fs::File::create(path).expect("create dump-inputs output");
    let mut written = 0usize;
    let mut lane_stats = LaneDumpStats::default();
    for (i, q) in questions.iter().take(n).enumerate() {
        if let Some(mut m) = grade_gate::build_question_materials(i, &q.question, &q.gold_key, ctx)
        {
            let lane_arm = match graph_arm {
                GraphArm::Reader => None,
                GraphArm::LaneHops(hops) => Some((hops, false)),
                GraphArm::LaneRel => Some((DEFAULT_HOPS, true)),
            };
            if let Some((hops, relation_targets)) = lane_arm {
                m.graph_material = build_lane_graph_material(
                    hops,
                    relation_targets,
                    &q.question,
                    &m.base_material,
                    ctx,
                    &mut lane_stats,
                );
            }
            let line = serde_json::to_string(&m).expect("serialize dump-inputs line");
            writeln!(out, "{line}").expect("write dump-inputs line");
            written += 1;
        }
    }
    out.flush().expect("flush dump-inputs output");
    println!("\ndump_inputs_written\t{written}");
    println!("dump_inputs_out\t{path}");
    println!("graph_arm\t{}", graph_arm.label());

    if graph_arm != GraphArm::Reader {
        // spec-26 R10: entity_grade emits these as key<TAB>value lines so
        // `specs/checks/26h-arms-dump.sh` can report them without
        // re-deriving them from the jsonl.
        println!("mean_graph_chars\t{:.1}", mean(&lane_stats.graph_chars));
        println!("mean_candidates\t{:.2}", mean(&lane_stats.candidates_total));
        println!("mean_seeds\t{:.2}", mean(&lane_stats.seeds));
        println!("mean_fanout_capped\t{:.2}", mean(&lane_stats.fanout_capped));
        println!(
            "mean_frontier_capped\t{:.2}",
            mean(&lane_stats.frontier_capped)
        );
        println!(
            "mean_hub_items_skipped\t{:.2}",
            mean(&lane_stats.hub_items_skipped)
        );
        println!(
            "mean_candidates_capped\t{:.2}",
            mean(&lane_stats.candidates_capped)
        );
        println!("lat_ms_mean\t{:.3}", mean_f64(&lane_stats.latency_ms));
        println!("lat_ms_p95\t{:.3}", p95(&lane_stats.latency_ms));
    }

    if graph_arm == GraphArm::LaneRel {
        // spec-27 R7: the hop count this arm ran at, and what relation
        // matching did, as key<TAB>value lines for `27r-arm-dump.sh`.
        println!("hops\t{DEFAULT_HOPS}");
        println!(
            "mean_relations_in_material\t{:.2}",
            mean(&lane_stats.relations_in_material)
        );
        println!(
            "mean_relation_terms\t{:.2}",
            mean(&lane_stats.relation_terms)
        );
        println!(
            "mean_common_terms_ignored\t{:.2}",
            mean(&lane_stats.relation_common_terms_ignored)
        );
        println!(
            "mean_relations_matched\t{:.2}",
            mean(&lane_stats.relation_relations_matched)
        );
        println!(
            "mean_relations_capped\t{:.2}",
            mean(&lane_stats.relation_relations_capped)
        );
        println!(
            "mean_zero_evidence_skipped\t{:.2}",
            mean(&lane_stats.relation_zero_evidence_skipped)
        );
        println!(
            "mean_no_live_evidence\t{:.2}",
            mean(&lane_stats.relation_no_live_evidence)
        );
    }
}

/// spec-27 R8: for each query, how many relations the OLD method surfaced
/// (`context_for_query`, `max_entities = 6` -- the call the hook made before
/// the lane) against how many `match_relations` matches with `LaneConfig`
/// defaults and `relation_targets = true` (zero-evidence already excluded).
/// Writes `idx<TAB>group<TAB>baseline_rels<TAB>new_rels<TAB>query` rows and
/// returns the process exit code. No judge call, no corpus load.
fn run_relation_share(dir: &str, queries_path: &str, out_path: &str) -> i32 {
    let text = match std::fs::read_to_string(queries_path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("FATAL: cannot read queries {queries_path:?}: {e}");
            return 2;
        }
    };
    let rows: Vec<serde_json::Value> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    if rows.is_empty() {
        eprintln!("FATAL: no queries parsed from {queries_path:?}");
        return 2;
    }
    let store = RedbStore::open(std::path::Path::new(dir)).expect("store");
    let (entities, relations) = store.dump_entity_graph().expect("graph");
    println!(
        "relation_share graph\t{} entities, {} relations",
        entities.len(),
        relations.len()
    );

    let baseline_cfg = ReaderConfig {
        max_entities: 6,
        ..ReaderConfig::default()
    };
    let lane = LaneConfig {
        relation_targets: true,
        ..LaneConfig::default()
    };
    let mut out = String::new();
    for (i, row) in rows.iter().enumerate() {
        let query = row["question"].as_str().unwrap_or("");
        let group = row["group"].as_str().unwrap_or("log");
        let baseline_rels = context_for_query(query, &entities, &relations, baseline_cfg)
            .relations
            .len();
        let (matched, _) = match_relations(query, &relations, &lane);
        out.push_str(&format!(
            "{i}\t{group}\t{baseline_rels}\t{}\t{}\n",
            matched.len(),
            query.replace(['\t', '\n'], " ")
        ));
    }
    if let Err(e) = std::fs::write(out_path, out) {
        eprintln!("FATAL: cannot write {out_path:?}: {e}");
        return 2;
    }
    println!("relation_share_rows\t{}", rows.len());
    println!("relation_share_out\t{out_path}");
    0
}

/// R4: `--ingest-scores <scores.jsonl>` -- reads back the judged scores,
/// applies the swap mapping (`agent_memory_core::grade_gate`, T4.1), and
/// prints the same population/CONFOUNDED/CLEAN/VERDICT blocks the FULL run
/// prints. Zero judge calls. Returns the process exit code (non-zero if fewer
/// than half the CLEAN questions were judged).
fn run_ingest_scores(path: &str, is_clean_map: &HashMap<usize, bool>) -> i32 {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("FATAL: cannot read scores file {path:?}: {e}");
            return 2;
        }
    };
    let lines: Vec<ScoreLine> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    println!("\nscores_read\t{}", lines.len());

    let report = grade_gate::ingest_scores(&lines, is_clean_map);

    println!("\n  --- raw scores (resolved through swap) ---");
    for line in &lines {
        let (b, g) = line.resolved();
        let clean = is_clean_map.get(&line.id).copied().unwrap_or(false);
        println!(
            "  [{}] base={b:.1} graph={g:.1}  delta={:+.1}{}{}",
            line.id,
            g - b,
            if line.swap { " (order swapped)" } else { "" },
            if clean {
                ""
            } else {
                " (confounded: not CLEAN)"
            }
        );
    }

    println!("\n  === G5 (ALL JUDGED -- CONFOUNDED, includes non-CLEAN questions) ===");
    println!("    judged questions : {}", report.confounded.judged);
    println!("    mean(base)       : {:.2}", report.confounded.mean_base);
    println!("    mean(graph)      : {:.2}", report.confounded.mean_graph);
    println!("    GAIN             : {:+.2}", report.confounded.gain);
    println!(
        "    win/loss/tie     : {}/{}/{}",
        report.confounded.wlt.graph_wins,
        report.confounded.wlt.base_wins,
        report.confounded.wlt.ties
    );
    println!(
        "    this number includes questions whose gold item was not retrieved and/or had\n\
         \x20   no graph coverage -- the graph could not possibly have helped those. It is\n\
         \x20   reported for transparency only; it is NOT the gate."
    );

    println!("\n  === G5 (CLEAN -- the gate) ===");
    println!("    CLEAN population       : {}", report.clean_total);
    println!("    clean judged questions : {}", report.clean.judged);
    println!("    mean(base)             : {:.2}", report.clean.mean_base);
    println!(
        "    mean(graph)            : {:.2}",
        report.clean.mean_graph
    );
    println!("    GAIN                   : {:+.2}", report.clean.gain);
    println!("    bar                    : >= +{G5_MIN_GAIN}");
    println!(
        "    win/loss/tie           : {}/{}/{}",
        report.clean.wlt.graph_wins, report.clean.wlt.base_wins, report.clean.wlt.ties
    );
    println!(
        "    VERDICT                : {}",
        grade_gate::verdict(&report.clean)
    );

    println!("\n  NOTE: a FAIL here does not contradict G4. G4 measured whether the");
    println!("  graph HOLDS new information. G5 measures whether ADDING it improves");
    println!("  an answer. Both can be true, and that outcome means: do not wire it");
    println!("  into the query path.");

    if !report.enough_clean_judged() {
        eprintln!(
            "\nFATAL: fewer than half the CLEAN questions were judged ({}/{})",
            report.clean.judged, report.clean_total
        );
        return 1;
    }
    0
}
