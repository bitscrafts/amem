fn copy_store(source: &Path, dest: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(dest)?;
    std::fs::copy(
        source.join("agent-memory.redb"),
        dest.join("agent-memory.redb"),
    )?;
    copy_dir_recursive(&source.join("fulltext"), &dest.join("fulltext"))?;
    let llm_cfg = source.join("llm-config.json");
    if llm_cfg.is_file() {
        std::fs::copy(&llm_cfg, dest.join("llm-config.json"))?;
    }
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let dest_path = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_recursive(&entry.path(), &dest_path)?;
        } else {
            std::fs::copy(entry.path(), &dest_path)?;
        }
    }
    Ok(())
}

/// Construct the embedder + `AgentMemory` for one scratch dir, identically
/// to `no_loss_gate.rs` (`concept_graph_enabled: false`).
async fn open_memory(data_dir: PathBuf) -> anyhow::Result<AgentMemory> {
    let embedder = tokio::task::block_in_place(FastEmbedEmbedder::default_model)?;
    let dim = embedder.dimension();
    let embedder: Box<dyn Embedder> = Box::new(embedder);
    let config = MemoryConfig {
        data_dir,
        embedding_dim: dim,
        calibration_sample_size: 256,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: false,
    };
    Ok(AgentMemory::new(config, embedder).await?)
}

/// Same cutoff formula as `AgentMemory::run_eviction` — kept identical so the
/// population `A` this probe assembles matches what `run_eviction` will
/// actually treat as candidates on `S3`.
fn cutoff_for(grace_days: f64) -> DateTime<Utc> {
    Utc::now() - chrono::Duration::seconds((grace_days * 86400.0) as i64)
}

/// Run `no_loss_probe` over `items` against `mem`, mirroring `no_loss_gate.rs`
/// exactly: precompute retrieval for every distinct derived query (async),
/// then hand `no_loss_probe` a synchronous cache lookup. When `map_condensed`
/// is set, every returned key `condensed/<k>` is rewritten to `<k>` before
/// scoring (see module docs, step 5).
async fn probe(
    mem: &AgentMemory,
    items: &[MemoryItem],
    map_condensed: bool,
) -> anyhow::Result<NoLossReport> {
    let df = document_frequencies(items);
    let mut cache: HashMap<String, Vec<String>> = HashMap::new();
    for item in items {
        let terms = rarest_terms(item, &df, TERMS_PER_QUERY);
        if terms.is_empty() {
            continue;
        }
        let query = terms.join(" ");
        if cache.contains_key(&query) {
            continue;
        }
        let mut got: Vec<String> = mem
            .retrieve_semantic(None, &query, K)
            .await?
            .into_iter()
            .map(|(i, _)| i.key)
            .collect();
        if map_condensed {
            for key in got.iter_mut() {
                if let Some(orig) = key.strip_prefix(CONDENSED_KEY_PREFIX) {
                    *key = orig.to_string();
                }
            }
        }
        cache.insert(query, got);
    }
    Ok(no_loss_probe(items, K, TERMS_PER_QUERY, |q, _k| {
        cache.get(q).cloned().unwrap_or_default()
    }))
}

/// Keys in `items` for which no distinctive term could be derived — computed
/// the same way `no_loss_probe` does internally, so per-population `skipped`
/// counts (below) attribute correctly instead of only being visible as one
/// undifferentiated total.
fn skipped_keys(items: &[MemoryItem]) -> HashSet<String> {
    let df = document_frequencies(items);
    items
        .iter()
        .filter(|it| rarest_terms(it, &df, TERMS_PER_QUERY).is_empty())
        .map(|it| it.key.clone())
        .collect()
}

struct SplitStats {
    total: usize,
    hit: usize,
    sibling: usize,
    unreachable: usize,
    skipped: usize,
    rate: f64,
}

fn split_stats(
    rep: &NoLossReport,
    skipped: &HashSet<String>,
    member: &HashSet<String>,
) -> SplitStats {
    let mut hit = 0usize;
    let mut sibling = 0usize;
    let mut unreachable = 0usize;
    for r in &rep.results {
        if !member.contains(&r.key) {
            continue;
        }
        match r.outcome {
            ProbeOutcome::Hit(_) => hit += 1,
            ProbeOutcome::Sibling => sibling += 1,
            ProbeOutcome::Unreachable => unreachable += 1,
        }
    }
    let skipped = skipped.iter().filter(|k| member.contains(*k)).count();
    let total = hit + sibling + unreachable;
    let rate = if total == 0 {
        0.0
    } else {
        unreachable as f64 / total as f64
    };
    SplitStats {
        total,
        hit,
        sibling,
        unreachable,
        skipped,
        rate,
    }
}

fn print_split(label: &str, s: &SplitStats) {
    println!("{label}_total\t{}", s.total);
    println!("{label}_hit\t{}", s.hit);
    println!("{label}_sibling\t{}", s.sibling);
    println!("{label}_unreachable\t{}", s.unreachable);
    println!("{label}_skipped\t{}", s.skipped);
    println!("{label}_rate\t{:.6}", s.rate);
}

fn print_full(label: &str, rep: &NoLossReport) {
    println!("{label}_total\t{}", rep.total());
    println!("{label}_hit\t{}", rep.hit);
    println!("{label}_sibling\t{}", rep.sibling);
    println!("{label}_unreachable\t{}", rep.unreachable);
    println!("{label}_skipped\t{}", rep.skipped);
    println!("{label}_rate\t{:.6}", rep.unreachable_rate());
    println!("{label}_mean_hit_rank\t{:.3}", rep.mean_hit_rank);
}

fn same_category(a: &ProbeOutcome, b: &ProbeOutcome) -> bool {
    matches!(
        (a, b),
        (ProbeOutcome::Hit(_), ProbeOutcome::Hit(_))
            | (ProbeOutcome::Sibling, ProbeOutcome::Sibling)
            | (ProbeOutcome::Unreachable, ProbeOutcome::Unreachable)
    )
}

async fn run(
    s1: PathBuf,
    s2: PathBuf,
    s3: PathBuf,
    s4: PathBuf,
    grace_days: f64,
) -> anyhow::Result<()> {
    // ------------------------------------------------------------- E0 on S1 --
    let l_items = load_corpus(&s1);
    println!("L\t{}", l_items.len());

    let census = {
        let store = RedbStore::open(&s1)?;
        store.archive_census()?
    };
    println!("archive_rows\t{}", census.rows);
    println!("archive_unreadable\t{}", census.unreadable);
    println!("live_and_archived\t{}", census.live_and_archived);
    println!("days_with_archive\t{}", census.per_date.len());
    for (day, n) in &census.per_date {
        println!("per_date\t{day}\t{n}");
    }

    let far_future = DateTime::<Utc>::MAX_UTC;
    let all_archived: Vec<MemoryItem> = {
        let store = RedbStore::open(&s1)?;
        let keys = store.list_archived_older_than(far_future)?;
        let mut items = Vec::with_capacity(keys.len());
        for k in &keys {
            if let Some((item, _)) = store.get_archived(k)? {
                items.push(item);
            }
        }
        items
    };
    let archived_condensations = all_archived.iter().filter(|i| is_condensation(i)).count();
    println!("archived_condensations\t{archived_condensations}");

    let mem_s1 = open_memory(s1.clone()).await?;
    let p_gate = probe(&mem_s1, &l_items, false).await?;
    print_full("P_gate", &p_gate);
    drop(mem_s1);

    // -------------------------------------------------------- E2(pre) on S2 --
    let cutoff = cutoff_for(grace_days);
    let a_items: Vec<MemoryItem> = {
        let store = RedbStore::open(&s2)?;
        let candidates = store.list_archived_older_than(cutoff)?;
        let mut items = Vec::new();
        for k in &candidates {
            if store.get_item(k)?.is_some() {
                continue; // live again — not part of the eviction population
            }
            if let Some((item, _)) = store.get_archived(k)? {
                items.push(item);
            }
        }
        items
    };
    println!("A\t{}", a_items.len());

    let mut u_items = l_items.clone();
    let u_keys: HashSet<String> = u_items.iter().map(|i| i.key.clone()).collect();
    for a in &a_items {
        if !u_keys.contains(&a.key) {
            u_items.push(a.clone());
        }
    }
    println!("U\t{}", u_items.len());
    let l_keys: HashSet<String> = l_items.iter().map(|i| i.key.clone()).collect();
    let u_skipped = skipped_keys(&u_items);

    let mem_s2 = open_memory(s2.clone()).await?;
    let p_pre = probe(&mem_s2, &u_items, true).await?;
    print_full("P_pre", &p_pre);
    print_split("P_pre_L", &split_stats(&p_pre, &u_skipped, &l_keys));
    drop(mem_s2);

    // ------------------------------------------------------- E2(post) on S3 --
    let mem_s3 = open_memory(s3.clone()).await?;
    let eviction_report = mem_s3.run_eviction(grace_days).await?;
    println!("eviction_report\t{eviction_report:?}");

    let p_post = probe(&mem_s3, &u_items, true).await?;
    print_full("P_post", &p_post);
    print_split("P_post_L", &split_stats(&p_post, &u_skipped, &l_keys));
    let s_keys: HashSet<String> = eviction_report.evicted_keys.iter().cloned().collect();
    print_split("P_post_S", &split_stats(&p_post, &u_skipped, &s_keys));

    // Flips: L items whose category changed pre -> post.
    let pre_by_key: HashMap<&str, &agent_memory_core::eval::ProbeResult> =
        p_pre.results.iter().map(|r| (r.key.as_str(), r)).collect();
    let post_by_key: HashMap<&str, &agent_memory_core::eval::ProbeResult> =
        p_post.results.iter().map(|r| (r.key.as_str(), r)).collect();
    for key in &l_keys {
        if let (Some(pre), Some(post)) =
            (pre_by_key.get(key.as_str()), post_by_key.get(key.as_str()))
            && !same_category(&pre.outcome, &post.outcome)
        {
            println!(
                "flip\t{key}\tquery={:?}\tpre={:?}\tpre_returned={:?}\tpost={:?}\tpost_returned={:?}",
                pre.query, pre.outcome, pre.returned, post.outcome, post.returned
            );
        }
    }

    // Every S item's post outcome.
    for key in &s_keys {
        match post_by_key.get(key.as_str()) {
            Some(r) => println!(
                "S_post\t{key}\tquery={:?}\toutcome={:?}\treturned={:?}",
                r.query, r.outcome, r.returned
            ),
            None => println!("S_post\t{key}\tSKIPPED (no distinctive term)"),
        }
    }

    // Per evicted key: chars_discarded, and missing_condensations.
    let a_by_key: HashMap<&str, &MemoryItem> =
        a_items.iter().map(|i| (i.key.as_str(), i)).collect();
    let mut missing_condensations: Vec<String> = Vec::new();
    for key in &eviction_report.evicted_keys {
        let original_chars = a_by_key
            .get(key.as_str())
            .map(|i| i.content.chars().count());
        let condensed = mem_s3.get_item(&condensed_key(key)).await?;
        match (original_chars, condensed) {
            (Some(orig), Some(c)) => {
                let cond_chars = c.content.chars().count();
                let discarded = orig.saturating_sub(cond_chars);
                println!(
                    "chars_discarded\t{key}\toriginal_chars={orig}\tcondensation_chars={cond_chars}\tchars_discarded={discarded}"
                );
            }
            (orig, None) => {
                missing_condensations.push(key.clone());
                println!(
                    "chars_discarded\t{key}\toriginal_chars={:?}\tcondensation_chars=MISSING",
                    orig
                );
            }
            (None, Some(c)) => {
                println!(
                    "chars_discarded\t{key}\toriginal_chars=UNKNOWN\tcondensation_chars={}",
                    c.content.chars().count()
                );
            }
        }
    }
    println!("missing_condensations\t{}", missing_condensations.len());
    for k in &missing_condensations {
        println!("missing_condensation_key\t{k}");
    }
    drop(mem_s3);

    // ------------------------------------------------------------- E1 on S4 --
    let archive_rows_before = {
        let store = RedbStore::open(&s4)?;
        store.archive_census()?.rows
    };
    println!("e1_archive_rows_before\t{archive_rows_before}");

    let mem_s4 = open_memory(s4.clone()).await?;
    #[allow(unused_mut)]
    let mut e1_opts = ConsolidateOptions {
        archive_grace_days: 0.0,
        ..Default::default()
    };
    #[cfg(feature = "llm")]
    {
        e1_opts.disable_llm = true;
    }
    let e1_report = mem_s4.consolidate(e1_opts).await?;
    println!(
        "e1_memories_hard_deleted\t{}",
        e1_report.memories_hard_deleted
    );
    drop(mem_s4);

    let archive_rows_after = {
        let store = RedbStore::open(&s4)?;
        store.archive_census()?.rows
    };
    println!("e1_archive_rows_after\t{archive_rows_after}");

    Ok(())
}
