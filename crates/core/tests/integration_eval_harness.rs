//! The measurement harness, exercised against a REAL store.
//!
//! These tests are deliberately written so that a *correct* system passes and a
//! *broken* one fails — which is the whole point of building a harness at all.
//! Each one names the failure it would catch.
//!
//! Design note: the harness lives in `crate::eval` and is pure (no store, no
//! network), so these tests wire it to a real `AgentMemory` to prove it measures
//! the thing it claims to.

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::eval::{
    ProbeOutcome, candidate_terms, document_frequencies, importance_shuffle_control, no_loss_probe,
    rarest_terms,
};
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::types::{MemoryItem, MemoryScope, Metadata};

fn config_for(dir: std::path::PathBuf) -> MemoryConfig {
    MemoryConfig {
        data_dir: dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    }
}

fn meta(topic: &str, tags: &[&str]) -> Metadata {
    Metadata {
        topic: topic.to_string(),
        related_topics: vec![],
        tags: tags.iter().map(|s| s.to_string()).collect(),
        scope: MemoryScope::Topic(topic.to_string()),
        timestamp: chrono::Utc::now(),
        importance: 0.7,
    }
}

fn item(key: &str, content: &str, tags: &[&str]) -> MemoryItem {
    MemoryItem {
        key: key.to_string(),
        content: content.to_string(),
        metadata: meta("probe", tags),
    }
}

fn tmp(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!(
        "amem-eval-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

// ---------------------------------------------------------------------------
// Term selection
// ---------------------------------------------------------------------------

#[test]
fn a_compound_identifier_survives_as_one_term() {
    // Why this matters: `bind_addr` must not be split into `bind` + `addr`.
    // Measured on the live store 2026-09-22 — `bind_addr` reached its own item,
    // `addr` did not. Splitting a specific identifier into two common words is
    // how an item becomes unreachable by its own vocabulary.
    //
    // The compound appears in a TAG here, and in a hyphenated KEY SEGMENT below;
    // both must survive whole.
    let it = item(
        "infra/runbook/agent-memory-containerfile",
        "x",
        &["bind_addr", "rest_port"],
    );
    let terms = candidate_terms(&it);
    assert!(
        terms.iter().any(|t| t == "bind_addr"),
        "a compound tag must survive whole; got {terms:?}"
    );
    assert!(
        !terms.iter().any(|t| t == "bind"),
        "it must NOT be split into a common word; got {terms:?}"
    );
    assert!(
        terms.iter().any(|t| t == "agent-memory-containerfile"),
        "a hyphenated key segment must survive whole; got {terms:?}"
    );
    // Assert the EXACT set, not just membership: a membership check passed even
    // when the compound was ALSO split, because the whole form was still present
    // (found by falsification — the test could not fail). The exact list catches
    // any split, duplicate or drop.
    let mut expected = vec![
        "bind_addr".to_string(),
        "rest_port".to_string(),
        "infra".to_string(),
        "runbook".to_string(),
        "agent-memory-containerfile".to_string(),
    ];
    let mut got = terms.clone();
    expected.sort();
    got.sort();
    assert_eq!(
        got, expected,
        "the term list must be exactly the tags plus each key segment whole"
    );
}

#[test]
fn type_tags_are_excluded_from_probe_terms() {
    // `type:` tags classify; they do not discriminate between two items.
    let it = item("t/a/b", "x", &["type:finding", "uniqueterm"]);
    let terms = candidate_terms(&it);
    assert!(!terms.iter().any(|t| t.starts_with("type:")), "{terms:?}");
    assert!(terms.iter().any(|t| t == "uniqueterm"), "{terms:?}");
}

#[test]
fn rarest_terms_prefers_low_document_frequency() {
    // A term in every item cannot discriminate; the probe must pick the rare one
    // or it is not testing reachability of the item *as itself*.
    let items = vec![
        item("t/common", "x", &["pervasive", "rareterm"]),
        item("t/o1", "x", &["pervasive"]),
        item("t/o2", "x", &["pervasive"]),
        item("t/o3", "x", &["pervasive"]),
    ];
    let df = document_frequencies(&items);
    assert_eq!(df.get("pervasive"), Some(&4));
    assert_eq!(df.get("rareterm"), Some(&1));
    let chosen = rarest_terms(&items[0], &df, 1);
    assert_eq!(
        chosen,
        vec!["rareterm".to_string()],
        "must pick the rare term"
    );
}

#[test]
fn term_selection_is_deterministic() {
    // A flaky harness is worse than none: the same corpus must give the same
    // queries, run to run.
    //
    // The three terms all appear EXACTLY ONCE, so document frequency cannot
    // separate them and the tie-break is what decides. Without a tie this test
    // passed even with the ordering reversed (found by falsification), i.e. it
    // was not exercising the thing it claims to test.
    let items = vec![item("t/x/yy", "x", &["zzz", "aaa", "mmm"])];
    let df = document_frequencies(&items);
    assert_eq!(df.get("zzz"), Some(&1));
    assert_eq!(df.get("aaa"), Some(&1));
    assert_eq!(df.get("mmm"), Some(&1));
    let a = rarest_terms(&items[0], &df, 3);
    let b = rarest_terms(&items[0], &df, 3);
    assert_eq!(a, b, "term selection must be stable across runs");
    // With equal df and equal length, the order must be alphabetical — a stable,
    // documented rule rather than whatever the sort happened to do.
    assert_eq!(
        a,
        vec!["aaa".to_string(), "mmm".to_string(), "zzz".to_string()]
    );
    // And length must outrank alphabet when df ties: `dddd` is longer (more
    // specific) than `aaa`, so it must come first even though`aaa` sorts first.
    let items2 = vec![item("t/y/zz", "x", &["aaa", "dddd"])];
    let df2 = document_frequencies(&items2);
    assert_eq!(
        rarest_terms(&items2[0], &df2, 2),
        vec!["dddd".to_string(), "aaa".to_string()]
    );
}

// ---------------------------------------------------------------------------
// No-loss probe
// ---------------------------------------------------------------------------

#[test]
fn the_probe_is_not_vacuous_when_retrieval_returns_nothing() {
    // ANTI-VACUITY: if `retrieve` always returns an empty list, every item must
    // be reported Unreachable. Without this, a probe wired to a broken retriever
    // would report zero loss and look healthy — the exact "failed night looks
    // like a clean night" defect this project has hit before.
    let items = vec![
        item("t/a/one", "x", &["alpha"]),
        item("t/b/two", "x", &["beta"]),
    ];
    let rep = no_loss_probe(&items, 10, 2, |_q, _k| Vec::new());
    assert_eq!(rep.total(), 2);
    assert_eq!(
        rep.unreachable, 2,
        "a dead retriever must show as total loss"
    );
    assert_eq!(rep.hit, 0);
    assert_eq!(rep.unreachable_rate(), 1.0);
}

#[test]
fn a_perfect_retriever_scores_a_perfect_probe() {
    // The other direction: if every item is returned first, the probe must say
    // so. Guards against a probe that can only ever report failure.
    let items = vec![
        item("t/a/one", "x", &["alpha"]),
        item("t/b/two", "x", &["beta"]),
    ];
    let all: Vec<String> = items.iter().map(|i| i.key.clone()).collect();
    // NOTE the mean rank: a retriever returning [a, b] for every query puts `b`
    // at position 2, so the mean is 1.5 — not 1.0. The point of the assertion is
    // that every item is REACHED, and that the rank is reported faithfully.
    let rep = no_loss_probe(&items, 10, 2, move |_q, _k| all.clone());
    assert_eq!(rep.hit, 2);
    assert_eq!(rep.unreachable, 0);
    assert_eq!(rep.mean_hit_rank, 1.5);
    assert_eq!(rep.unreachable_rate(), 0.0);
}

#[test]
fn a_sibling_counts_as_reachable_not_lost() {
    // Ledger noise: many activity rows share a family. Finding a sibling means
    // the family was reachable, which must NOT be scored as knowledge loss.
    let items = vec![
        item("workspace/activity/20260922/task-a", "x", &["ledgerrow"]),
        item("workspace/activity/20260922/task-b", "x", &["ledgerrow"]),
    ];
    // The retriever always returns task-b: for task-b itself that is a HIT, for
    // task-a it is a SIBLING. Either way NOTHING is lost, which is the point.
    let sibling = vec!["workspace/activity/20260922/task-b".to_string()];
    let rep = no_loss_probe(&items, 10, 1, move |_q, _k| sibling.clone());
    assert_eq!(rep.hit, 1, "the returned item is a hit for itself");
    assert_eq!(rep.sibling, 1, "the other is a sibling of it");
    assert_eq!(rep.unreachable, 0, "a sibling is not knowledge loss");
    assert_eq!(rep.total(), 2);
}

#[test]
fn an_unreachable_item_is_reported_with_its_query() {
    // The diagnosis must travel with the result, or a failure cannot be acted on.
    let items = vec![item("t/a/unfindable", "x", &["rareterm"])];
    let other = vec!["t/z/different".to_string()];
    let rep = no_loss_probe(&items, 10, 1, move |_q, _k| other.clone());
    assert_eq!(rep.unreachable, 1);
    let r = &rep.results[0];
    assert_eq!(r.outcome, ProbeOutcome::Unreachable);
    // Which term wins is decided by df, then length, then alphabet — deterministic
    // but not something to hardcode. What matters is that the query that FAILED is
    // recorded, along with what actually came back.
    assert!(!r.query.is_empty(), "the failing query must be recorded");
    assert!(
        candidate_terms(&items[0]).contains(&r.query),
        "the recorded query must be one of the item's own terms, got {:?}",
        r.query
    );
    assert_eq!(r.returned, vec!["t/z/different".to_string()]);
}

#[test]
fn items_with_no_usable_terms_are_counted_not_silently_dropped() {
    // A silent skip could hide a whole class of unreachable items.
    let items = vec![item("t/the", "x", &["the", "and"])];
    let rep = no_loss_probe(&items, 10, 2, |_q, _k| Vec::new());
    assert_eq!(rep.skipped, 1, "skips must be visible");
    assert_eq!(rep.total(), 0);
}

#[test]
fn the_probe_finds_a_real_item_in_a_real_store() {
    // END-TO-END against a live AgentMemory: the harness must actually work
    // against the production code path, not just against closures.
    let dir = tmp("e2e");
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();

    let (mem, items) = rt.block_on(async {
        let embedder = Box::new(MockEmbedder::new(8));
        let mem = AgentMemory::new(config_for(dir.clone()), embedder).await.unwrap();
        // The content MUST contain the terms the probe will derive from the key
        // and tags. BM25 indexes CONTENT only (verified: `fulltext.rs` builds its
        // QueryParser over `content_field`), so a corpus whose content never
        // mentions its own subject is unreachable by construction — real items
        // discuss what their key names, and the fixture has to model that.
        let corpus = vec![
            (
                "probe/scheduler-pooling-alpha",
                "scheduler pooling alpha: the scheduler pools alpha particles into the buffer",
            ),
            (
                "probe/tokenizer-compound-ids",
                "tokenizer compound ids: compound identifiers like bind_addr must survive tokenizing",
            ),
            (
                "probe/unrelated-gardening",
                "unrelated gardening: tomatoes need watering in the morning",
            ),
        ];
        let mut out = Vec::new();
        for (k, c) in &corpus {
            mem.upsert_insight(MemoryItem {
                key: k.to_string(),
                content: c.to_string(),
                metadata: meta("probe", &["type:finding"]),
            })
            .await
            .unwrap();
            out.push(item(k, c, &["type:finding"]));
        }
        mem.flush().await.unwrap();
        (mem, out)
    });

    // Probe using the real retrieve_semantic as the retriever.
    let report = rt.block_on(async {
        let mut results = Vec::new();
        let df = document_frequencies(&items);
        for it in &items {
            let terms = rarest_terms(it, &df, 2);
            let q = terms.join(" ");
            let got = mem
                .retrieve_semantic(Some("probe"), &q, 10)
                .await
                .unwrap()
                .into_iter()
                .map(|(i, _)| i.key)
                .collect::<Vec<_>>();
            results.push((it.key.clone(), q, got));
        }
        results
    });

    println!("--- live probe over 3 items ---");
    let mut hits = 0;
    for (key, q, got) in &report {
        let hit = got.contains(key);
        if hit {
            hits += 1;
        }
        println!("  {} q={q:?} -> {got:?}", if hit { "HIT " } else { "MISS" });
    }
    assert!(
        hits >= 2,
        "the harness must find items it can find; got {hits}/3 (a 0 would mean the harness measures nothing)"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Importance-shuffle control
// ---------------------------------------------------------------------------

#[test]
fn the_control_detects_that_importance_is_inert() {
    // THE QUESTION THE CONTROL EXISTS FOR: is the importance multiplier doing any
    // work? If a score function ignores importance entirely, shuffling it must
    // change nothing, and the control must say so (`inert`). That is the signal
    // that further tuning of importance cannot possibly affect retrieval order.
    let items: Vec<MemoryItem> = (0..8)
        .map(|i| item(&format!("t/a/item{i}"), "x", &["tag"]))
        .collect();
    // score ignores the importance argument entirely -> order is fixed
    let ctl = importance_shuffle_control(|it, _imp| it.key.len() as f64, &items, 8);
    assert!(
        ctl.inert,
        "a score that ignores importance must read as inert; got {ctl:?}"
    );
    assert_eq!(ctl.top_k_overlap, 8);
}

#[test]
fn the_control_detects_a_ranking_that_depends_on_importance() {
    // The other direction: when importance IS the score, shuffling it must move
    // items. Without this, a control that always reported `inert` would look
    // like a clean bill of health for every ranking in the system.
    let mut items: Vec<MemoryItem> = (0..8)
        .map(|i| {
            let mut it = item(&format!("t/a/item{i}"), "x", &["tag"]);
            it.metadata.importance = i as f32 / 10.0;
            it
        })
        .collect();
    items.sort_by(|a, b| a.key.cmp(&b.key));
    let ctl = importance_shuffle_control(|_it, imp| imp, &items, 8);
    assert!(
        !ctl.inert,
        "a score that IS importance must not read as inert; got {ctl:?}"
    );
    // NOTE: top_k_overlap is NOT usable here — with k >= N the top-k is the whole
    // set, so its overlap with itself is 8 however the order changed (measured).
    // The rank correlation is the honest signal at this k.
    assert!(
        ctl.rank_correlation < 0.9,
        "shuffling importance must scramble the order; got {ctl:?}"
    );

    // At a meaningful k < N, top_k_overlap DOES carry information, so assert the
    // property where it is valid.
    let ctl_k4 = importance_shuffle_control(|_it, imp| imp, &items, 4);
    assert!(
        ctl_k4.top_k_overlap < 4,
        "at k=4 the top-4 must change when importance is shuffled; got {ctl_k4:?}"
    );
}

#[test]
fn the_control_is_deterministic() {
    // A flaky control is worse than none: the same input must give the same answer.
    let items: Vec<MemoryItem> = (0..6)
        .map(|i| {
            let mut it = item(&format!("t/a/item{i}"), "x", &["tag"]);
            it.metadata.importance = 0.5;
            it
        })
        .collect();
    let a = importance_shuffle_control(|_it, imp| imp, &items, 6);
    let b = importance_shuffle_control(|_it, imp| imp, &items, 6);
    assert_eq!(a.top_k_overlap, b.top_k_overlap);
    assert_eq!(a.rank_correlation, b.rank_correlation);
    assert_eq!(a.inert, b.inert);
}

#[test]
fn the_shuffle_actually_decorrelates_from_input_order() {
    // Falsification found that replacing the shuffle with a CONSTANT still passed
    // every control test — because a constant is enough to make "inert" report the
    // truth. What it does not do is break correlation with the input order, so a
    // ranking that happened to follow insertion order would survive the control by
    // accident. This asserts the shuffle is genuinely unordered.
    //
    // All importances are EQUAL, so the real ordering is the stable (insertion)
    // order. If the shuffle were a no-op or a constant, the shuffled ordering
    // would be identical to it, and the control would be blind to correlation.
    let items: Vec<MemoryItem> = (0..12)
        .map(|i| {
            let mut it = item(&format!("t/a/item{i}"), "x", &["tag"]);
            it.metadata.importance = 0.5;
            it
        })
        .collect();
    let ctl = importance_shuffle_control(|_it, imp| imp, &items, 6);
    assert!(
        ctl.top_k_overlap < 6,
        "with equal importance the shuffled top-6 must NOT reproduce the insertion \
         order — otherwise the shuffle is not shuffling; got {ctl:?}"
    );
}
