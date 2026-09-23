//! C55 step 1 — decompose the residual on the no-loss probe.
//!
//! Usage: `cargo run --release -p agent-memory-core --example c55_decompose -- <data_dir>`
//!
//! Point it at a COPY of the store, never the live one (redb is single-writer).
//!
//! For every item the probe (`eval::no_loss_probe`'s query construction) would
//! call UNREACHABLE, this classifies WHY, term by term, against the raw BM25
//! index directly (`FulltextIndex::search`, bypassing the vector lane and RRF —
//! this harness's `MockEmbedder` carries no signal, so isolating BM25 is the
//! only way to get a real mechanism read):
//!
//! - PARSE_ERROR: the combined query fails to parse at all (a term like
//!   `pair:foo/bar` is read by tantivy as a `field:value` qualifier; no such
//!   field exists, so the WHOLE query errors and the probe (correctly) counts
//!   that as no results).
//! - ABSENT: every term parses fine alone, but not one of them returns the
//!   item even in a search of the whole corpus (k = corpus size). The term is
//!   not in the index for this item at all.
//! - LOW_RANK: at least one term finds the item alone, at some rank, but the
//!   COMBINED query (or the k=10 cut) does not.
use agent_memory_core::eval::{document_frequencies, rarest_terms};
use agent_memory_core::fulltext::FulltextIndex;
use agent_memory_core::graph_lane::load_corpus;

const TERMS_PER_QUERY: usize = 3;
const K: usize = 10;

fn main() {
    let dir = std::env::args()
        .nth(1)
        .expect("usage: c55_decompose <data_dir>");
    let data_dir = std::path::PathBuf::from(&dir);

    let items = load_corpus(&data_dir);
    println!("loaded {} items from {}", items.len(), data_dir.display());
    let corpus_size = items.len();

    let index = FulltextIndex::open_or_create(&data_dir).expect("open fulltext index (read path)");
    assert!(
        !index.reindex_required(),
        "index required a rebuild from ITEMS — this diagnostic reads the index as-is, run the real probe first if this fires"
    );

    let df = document_frequencies(&items);

    let mut parse_error = 0usize;
    let mut absent = 0usize;
    let mut low_rank = 0usize;
    let mut reachable = 0usize; // combined query actually finds it within K — not part of the residual

    println!("\n-- PARSE_ERROR items --");
    for item in &items {
        let terms = rarest_terms(item, &df, TERMS_PER_QUERY);
        if terms.is_empty() {
            continue;
        }
        let query = terms.join(" ");

        let combined = index.search(&query, K);
        let combined_hit = match &combined {
            Ok(results) => results.iter().any(|(k, _)| k == &item.key),
            Err(_) => false,
        };

        if combined_hit {
            reachable += 1;
            continue;
        }

        if combined.is_err() {
            parse_error += 1;
            println!(
                "  {}  query={:?}  err={}",
                item.key,
                query,
                combined.as_ref().err().unwrap()
            );
            continue;
        }

        // Combined query parsed and ran, but did not surface the item within K.
        // Test each term ALONE, over the WHOLE corpus, to tell "absent" from
        // "low rank": absent = no single term (parsed OK) ever returns this
        // item, even with k = corpus_size; low_rank = at least one does, just
        // not inside K (or not combined).
        let mut best_alone_rank: Option<usize> = None;
        let mut any_term_parsed = false;
        for term in &terms {
            match index.search(term, corpus_size.max(K)) {
                Ok(results) => {
                    any_term_parsed = true;
                    if let Some(pos) = results.iter().position(|(k, _)| k == &item.key) {
                        let rank = pos + 1;
                        best_alone_rank =
                            Some(best_alone_rank.map_or(rank, |b: usize| b.min(rank)));
                    }
                }
                Err(_) => {
                    // This single term alone is unparseable (rare: only if the
                    // whole 3-term join's error came from one specific term).
                }
            }
        }

        if !any_term_parsed {
            // every single term failed to parse alone too — still a parse-class defect.
            parse_error += 1;
            println!(
                "  {}  query={:?}  (every single term unparseable too)",
                item.key, query
            );
            continue;
        }

        match best_alone_rank {
            None => {
                absent += 1;
            }
            Some(_) => {
                low_rank += 1;
            }
        }
    }

    // Everything else (never entered the loop's unreachable branches) is
    // reachable-by-BM25-alone within K, or is a "sibling"-shaped case the
    // probe's key-family check would catch; not this diagnostic's concern.
    let sibling_or_other = corpus_size - reachable - parse_error - absent - low_rank;

    println!(
        "\n== C55 decomposition ({corpus_size} items, k={K}, terms_per_query={TERMS_PER_QUERY}) =="
    );
    println!("  reachable by BM25 alone within k : {reachable}");
    println!("  PARSE_ERROR (combined query errors, or every single term does) : {parse_error}");
    println!("  ABSENT      (no single term ever finds it, at any rank)        : {absent}");
    println!("  LOW_RANK    (some single term finds it, combined/k=10 does not): {low_rank}");
    println!(
        "  (untouched/skipped/other, not classified above)                : {sibling_or_other}"
    );
}
