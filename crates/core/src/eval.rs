//! Memory-quality evaluation — the measurement harness.
//!
//! WHY THIS EXISTS
//! ---------------
//! Every ranking, decay and consolidation decision in this project is a
//! *plausible* choice that has never been measured. The concept graph cost
//! 1.46 GB and 9–12 minutes a night while having **no reader at all**; the
//! retention ladder, the re-scoring pass and the type ladder are all reasoned
//! but unfalsified. The gap is not mechanism, it is *measurement*. Without a
//! harness, a later change that makes retrieval WORSE is indistinguishable from
//! one that makes it better.
//!
//! THE PREMISE THIS REPLACES (and why it was wrong)
//! ------------------------------------------------
//! The planned design was "mine `workspace/activity` for free (query, key-used)
//! pairs". Reconnaissance on 2026-09-22 killed that premise by measurement:
//!
//!   * the only real query log is `$GATE_DIR/<task>.query`, and of 32 files only
//!     **4** are user messages — **28 are internal prompts** (skill-review, cron
//!     prompts) and 28 of 32 are byte-identical duplicates;
//!   * activity records never stored which key a search returned, so there is no
//!     (query, answer) pair to mine in the first place.
//!
//! So the harness must be **label-free**. The signal comes from the corpus
//! itself and from invariants we already believe.
//!
//! TWO MEASURES
//! ------------
//! 1. [`no_loss_probe`] — for each item, build a query from its OWN distinctive
//!    terms and ask whether the item comes back in the top-k. An item that
//!    cannot be found by a query derived from itself is **stored but
//!    unreachable**, which is exactly what `docs/ops/KNOWLEDGE-PRESERVATION.md`
//!    ("knowledge is not lost, ever") claims cannot happen. Until now that rule
//!    was untestable. Measured on the live store 2026-09-22: 90% exact hit,
//!    2% sibling, 8% unreachable — and all three unreachable cases were items
//!    whose distinctive terms are compound identifiers (`bind_addr`,
//!    `orch_request_timeout`), which is a *tokenizer* signal, not a ranking one.
//!
//! 2. [`importance_shuffle_control`] — re-rank the SAME candidate set with
//!    importance shuffled (deterministically) and compare the orderings. This is
//!    opus's control for a specific question: **is the importance multiplier
//!    doing anything?** If shuffled-importance preserves the ranking, then
//!    importance is not influencing retrieval order at all, and effort spent
//!    tuning it is effort spent on nothing.
//!
//! Both are deliberately cheap and deterministic: no LLM, no labels, no network.
//!
//! WHAT THIS IS NOT
//! ----------------
//! It is not a benchmark against external memory datasets (LoCoMo, LongMemEval).
//! Those need labels and a fixed corpus; this must run against the *live* store
//! on every change. It is a **regression detector**, not a leaderboard.

use std::collections::{HashMap, HashSet};

use crate::types::MemoryItem;

// ---------------------------------------------------------------------------
// 1. No-loss probe
// ---------------------------------------------------------------------------

/// A single probe outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeOutcome {
    /// The item was returned at this 1-based rank.
    Hit(usize),
    /// The item was not returned, but an item from the same key *family* was
    /// (e.g. a sibling activity row). Tolerable: the family was reachable.
    Sibling,
    /// The item was not returned and nothing from its family was either. This is
    /// the defect the KNOWLEDGE-PRESERVATION rule forbids.
    Unreachable,
}

/// One item's probe result, kept whole so a failure is inspectable.
#[derive(Debug, Clone)]
pub struct ProbeResult {
    pub key: String,
    pub query: String,
    pub outcome: ProbeOutcome,
    /// The keys actually returned, for diagnosing a miss.
    pub returned: Vec<String>,
}

/// Aggregate over a probe run.
#[derive(Debug, Clone, Default)]
pub struct NoLossReport {
    pub hit: usize,
    pub sibling: usize,
    pub unreachable: usize,
    /// Mean 1-based rank over hits only (lower is better).
    pub mean_hit_rank: f64,
    /// Items skipped because no distinctive term could be derived (title and
    /// tags were entirely stopwords). Reported so a silent skip cannot hide.
    pub skipped: usize,
    pub results: Vec<ProbeResult>,
}

impl NoLossReport {
    pub fn total(&self) -> usize {
        self.hit + self.sibling + self.unreachable
    }

    /// Fraction of probed items that could not be reached by their own terms.
    /// This is the number the regression gate watches.
    pub fn unreachable_rate(&self) -> f64 {
        let t = self.total();
        if t == 0 {
            0.0
        } else {
            self.unreachable as f64 / t as f64
        }
    }
}

/// Words that carry no discriminative signal in this corpus. Deliberately
/// CLOSED-CLASS ONLY (articles, auxiliaries, generic ledger verbs) — never domain
/// nouns. `test`, `model` and `spec` are frequent here because the corpus is
/// *about* them, and a hand-written list cannot keep up; corpus-relative rarity
/// (see [`rarest_terms`]) handles those instead.
const PROBE_STOPWORDS: &[&str] = &[
    "the",
    "and",
    "for",
    "with",
    "from",
    "that",
    "this",
    "into",
    "over",
    "only",
    "also",
    "have",
    "been",
    "will",
    "what",
    "when",
    "where",
    "which",
    "they",
    "their",
    "them",
    "then",
    "than",
    "more",
    "some",
    "such",
    "most",
    "like",
    "well",
    "even",
    "back",
    "much",
    "come",
    "here",
    "just",
    "know",
    "take",
    "make",
    "does",
    "your",
    "very",
    "still",
    "each",
    "both",
    "same",
    "other",
    "through",
    "after",
    "before",
    "between",
    "being",
    "those",
    "these",
    "about",
    "would",
    "could",
    "should",
    "item",
    "items",
    "task",
    "turn",
    "model",
    "platform",
    "exit",
    "completed",
    "none",
    "null",
    "unknown",
    "true",
    "false",
];

fn is_stopword(t: &str) -> bool {
    PROBE_STOPWORDS.contains(&t)
}

/// Every candidate term of an item: its tags (minus the `type:` namespace) and
/// the alphanumeric runs of its key.
///
/// The KEY is used, not the content: a key is authored, short, and names the
/// thing, so it is what a person would search for. Content would flood the query
/// with prose and stopwords.
///
/// Punctuation runs are preserved as single tokens (`bind_addr`), because
/// splitting them (`bind`, `addr`) turns a specific identifier into two common
/// words — measured 2026-09-22: `bind_addr` hit its own item, `addr` did not.
pub fn candidate_terms(item: &MemoryItem) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let push = |t: String, out: &mut Vec<String>, seen: &mut HashSet<String>| {
        if t.len() >= 3 && !is_stopword(&t) && seen.insert(t.clone()) {
            out.push(t);
        }
    };

    for tag in &item.metadata.tags {
        // `type:` tags classify, they do not discriminate between items.
        if tag.starts_with(crate::types::TYPE_TAG_PREFIX) {
            continue;
        }
        push(tag.to_lowercase(), &mut out, &mut seen);
    }

    // Key segments, and the whole-key token with punctuation kept.
    for seg in item.key.split('/') {
        if seg.is_empty() {
            continue;
        }
        push(seg.to_lowercase(), &mut out, &mut seen);
        // A punctuation-joined segment (`bind_addr`, `orch_request_timeout`,
        // `20260525-rs-embedded-crates`) is deliberately ONE term. Splitting it
        // into `bind` + `addr` would replace a specific identifier with two
        // common words, which is exactly how an item becomes unreachable by its
        // own vocabulary (measured on the live store 2026-09-22: `bind_addr`
        // reached its item, `addr` did not). `push` already de-duplicates, so
        // nothing more is needed here — the guard is that we never split.
        debug_assert!(
            !seg.contains(['_', '-', '.']) || out.iter().any(|t| t == &seg.to_lowercase()),
            "a punctuation-joined segment must be present as ONE term"
        );
    }
    out
}

/// Choose an item's `n` MOST DISTINCTIVE terms, using document frequency over
/// the corpus.
///
/// Rarity is the whole point: a term present in every item ("amem") cannot
/// discriminate, and a query built from common words is a poor test of whether
/// the item is reachable *as itself*. Ties break on length (longer is more
/// specific) and then alphabetically, so the result is deterministic.
pub fn rarest_terms(item: &MemoryItem, df: &HashMap<String, u32>, n: usize) -> Vec<String> {
    let mut terms = candidate_terms(item);
    terms.sort_by(|a, b| {
        let da = df.get(a).copied().unwrap_or(0);
        let db = df.get(b).copied().unwrap_or(0);
        da.cmp(&db)
            .then_with(|| b.len().cmp(&a.len()))
            .then_with(|| a.cmp(b))
    });
    terms.truncate(n);
    terms
}

/// Document frequency of every candidate term across `items`.
pub fn document_frequencies(items: &[MemoryItem]) -> HashMap<String, u32> {
    let mut df: HashMap<String, u32> = HashMap::new();
    for it in items {
        for t in candidate_terms(it) {
            *df.entry(t).or_insert(0) += 1;
        }
    }
    df
}

/// Key family: everything up to the last two segments, with any trailing date
/// or session id stripped. Two activity rows from the same day are siblings.
pub(crate) fn key_family(key: &str) -> String {
    let parts: Vec<&str> = key.split('/').collect();
    // Drop a trailing date-ish or hash-ish segment, then the leaf.
    let mut keep = parts.len().saturating_sub(1);
    while keep > 0 {
        let seg = parts[keep - 1];
        let looks_like_noise = seg.len() >= 8
            && seg
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == '-' || c == '_');
        if looks_like_noise {
            keep -= 1;
        } else {
            break;
        }
    }
    parts[..keep.max(1)].join("/")
}

/// Run the no-loss probe.
///
/// `retrieve` is injected rather than called directly so this module stays
/// testable without a live store and so a caller can probe any retrieval
/// configuration — including two side by side, which is how a ranking change is
/// compared.
pub fn no_loss_probe<F>(
    items: &[MemoryItem],
    k: usize,
    terms_per_query: usize,
    retrieve: F,
) -> NoLossReport
where
    F: Fn(&str, usize) -> Vec<String>,
{
    let df = document_frequencies(items);
    let mut rep = NoLossReport::default();
    let mut rank_sum: usize = 0;

    for item in items {
        let terms = rarest_terms(item, &df, terms_per_query);
        if terms.is_empty() {
            // Reported, never silently dropped: a skip could otherwise hide a
            // systematic class of unreachable items.
            rep.skipped += 1;
            continue;
        }
        let query = terms.join(" ");
        let returned = retrieve(&query, k);
        let outcome = if let Some(pos) = returned.iter().position(|r| r == &item.key) {
            rank_sum += pos + 1;
            ProbeOutcome::Hit(pos + 1)
        } else if returned
            .iter()
            .any(|r| key_family(r) == key_family(&item.key))
        {
            ProbeOutcome::Sibling
        } else {
            ProbeOutcome::Unreachable
        };
        match outcome {
            ProbeOutcome::Hit(_) => rep.hit += 1,
            ProbeOutcome::Sibling => rep.sibling += 1,
            ProbeOutcome::Unreachable => rep.unreachable += 1,
        }
        rep.results.push(ProbeResult {
            key: item.key.clone(),
            query,
            outcome,
            returned,
        });
    }

    rep.mean_hit_rank = if rep.hit == 0 {
        0.0
    } else {
        rank_sum as f64 / rep.hit as f64
    };
    rep
}

// ---------------------------------------------------------------------------
// 2. Importance-shuffle control
// ---------------------------------------------------------------------------

/// Re-rank the same candidate set with importance shuffled, and report how much
/// the ordering changed.
///
/// THE QUESTION THIS ANSWERS: is the importance multiplier doing any work? If
/// shuffling importance leaves the top-k unchanged, importance is not
/// influencing retrieval order, and tuning it is wasted effort. This is a
/// CONTROL, not a metric — it has no "good" value; it tells you whether further
/// work on importance can matter at all.
#[derive(Debug, Clone, Default)]
pub struct ShuffleControl {
    /// How many of the top-k keys are the same under shuffled importance.
    ///
    /// CAUTION: when `k >= items.len()`, "top-k" is the whole set, so this is
    /// trivially equal to `k` no matter how the ORDER changed — measured
    /// 2026-09-22: k=8 of 8 gave overlap=8 with a rank correlation of 0.024.
    /// Overlap only carries information for `k < items.len()`; [`Self::inert`]
    /// deliberately consults the rank correlation as well so it stays correct
    /// in that case.
    pub top_k_overlap: usize,
    /// The k actually compared.
    pub k: usize,
    /// Spearman-style rank agreement over the items present in both orderings.
    /// 1.0 = identical order, 0.0 = unrelated, -1.0 = reversed.
    pub rank_correlation: f64,
    /// True when shuffling changed nothing at all — treat importance as inert.
    pub inert: bool,
}

/// Deterministic shuffle: a stable hash of the key, so the "random" order is
/// reproducible across runs and machines (a flaky control is worse than none).
fn shuffle_factor(key: &str) -> f64 {
    // FNV-1a, mapped into [0,1).
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    (h % 10_000) as f64 / 10_000.0
}

/// Compare a ranking against the same ranking with importance shuffled.
pub fn importance_shuffle_control(
    mut score_of: impl FnMut(&MemoryItem, f64) -> f64,
    items: &[MemoryItem],
    k: usize,
) -> ShuffleControl {
    let real: Vec<MemoryItem> = {
        let mut v: Vec<MemoryItem> = items.to_vec();
        v.sort_by(|a, b| {
            let sa = score_of(a, f64::from(a.metadata.importance));
            let sb = score_of(b, f64::from(b.metadata.importance));
            sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal)
        });
        v
    };

    let shuffled: Vec<MemoryItem> = {
        let mut v: Vec<MemoryItem> = items.to_vec();
        v.sort_by(|a, b| {
            let sa = score_of(a, shuffle_factor(&a.key));
            let sb = score_of(b, shuffle_factor(&b.key));
            sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal)
        });
        v
    };

    let real_keys: Vec<&str> = real.iter().take(k).map(|i| i.key.as_str()).collect();
    let shuf_keys: Vec<&str> = shuffled.iter().take(k).map(|i| i.key.as_str()).collect();
    let overlap = real_keys.iter().filter(|k| shuf_keys.contains(k)).count();

    // Rank agreement over items present in both top-`k` lists.
    let pos_real: HashMap<&str, usize> =
        real_keys.iter().enumerate().map(|(i, k)| (*k, i)).collect();
    let pos_shuf: HashMap<&str, usize> =
        shuf_keys.iter().enumerate().map(|(i, k)| (*k, i)).collect();
    let shared: Vec<&str> = pos_real
        .keys()
        .filter(|k| pos_shuf.contains_key(**k))
        .copied()
        .collect();
    let rank_correlation = if shared.len() < 2 {
        // With <2 shared items the correlation is undefined; report 1.0 (perfect
        // agreement) only when the lists are identical, else 0.0.
        if overlap == real_keys.len() && real_keys.len() == shuf_keys.len() {
            1.0
        } else {
            0.0
        }
    } else {
        let n = shared.len() as f64;
        let d2: f64 = shared
            .iter()
            .map(|k| {
                let a = pos_real[*k] as f64;
                let b = pos_shuf[*k] as f64;
                (a - b) * (a - b)
            })
            .sum();
        1.0 - (6.0 * d2) / (n * (n * n - 1.0))
    };

    ShuffleControl {
        top_k_overlap: overlap,
        k,
        rank_correlation,
        inert: overlap == real_keys.len()
            && real_keys.len() == shuf_keys.len()
            && rank_correlation == 1.0,
    }
}
