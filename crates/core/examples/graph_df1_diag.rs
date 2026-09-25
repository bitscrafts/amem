//! Resolve the "Null reports MORE df=1 seeds (92) than Raw (57)" contradiction.
//!
//! OPUS'S ARGUMENT: the Null seed is drawn with `**d == target_df` where
//! `target_df = content_df(anchor_pick)`. So every Null seed has the SAME df as
//! that item's Raw anchor, and Null's population is a SUBSET of Raw's. Hence
//! `Null.seeds_with_df1 <= Raw.seeds_with_df1`. The report says 92 > 57.
//!
//! The numbers reproduce identically across runs, so either the reasoning or the
//! shipped loop is wrong. This probe recomputes both counts from the same
//! selection rules, using only public APIs, and reports where the extra df=1
//! seeds come from.
//!
//! Usage: `graph_df1_diag <data_dir>`

use agent_memory_core::graph::{ConceptGraph, extract_concepts};
use agent_memory_core::graph_lane::load_corpus;
use agent_memory_core::types::MemoryItem;
use std::collections::{BTreeMap, HashMap};

/// Same rule as the shipped private `masked_eligible` (kept in sync by hand;
/// this is a throwaway diagnostic, not production code).
fn masked_eligible(concept: &str, item: &MemoryItem) -> bool {
    let key_lc = item.key.to_lowercase();
    let content_lc = item.content.to_lowercase();
    let tags_lc: Vec<String> = item
        .metadata
        .tags
        .iter()
        .map(|t| t.to_lowercase())
        .collect();
    concept.split('_').all(|part| {
        !key_lc.contains(part)
            && !content_lc.contains(part)
            && !tags_lc.iter().any(|t| t.contains(part))
    })
}

fn main() {
    let dir = std::env::args()
        .nth(1)
        .expect("usage: graph_df1_diag <data_dir>");
    let items = load_corpus(&std::path::PathBuf::from(&dir));

    // content_df: item-df over extract_concepts — the same definition the shipped
    // `content_document_frequencies` uses.
    let mut content_df: HashMap<String, u32> = HashMap::new();
    for it in &items {
        for c in extract_concepts(&it.content, &it.metadata.tags) {
            *content_df.entry(c).or_insert(0) += 1;
        }
    }

    let graph = ConceptGraph::new();
    {
        let all = items
            .iter()
            .map(|i| (i.content.as_str(), i.metadata.tags.as_slice()));
        graph.rebuild_from_items(all);
    }

    let mut raw_total = 0usize;
    let mut raw_df1 = 0usize;
    let mut null_total = 0usize;
    let mut null_df1 = 0usize;
    let mut skipped = 0usize;
    // anchors whose df == 1, split by whether Null had a candidate
    let mut df1_with_null_cand = 0usize;
    let mut anchor_missing_from_df = 0usize;
    let mut by_df: BTreeMap<u32, (usize, usize)> = BTreeMap::new();

    for item in &items {
        let own = extract_concepts(&item.content, &item.metadata.tags);
        if own.is_empty() {
            continue;
        }
        // Reproduce the 'anchors loop exactly.
        let mut anchor: Option<String> = None;
        'anchors: for c in &own {
            for cand in graph.related(c, 10) {
                if !own.contains(&cand) && masked_eligible(&cand, item) {
                    anchor = Some(cand);
                    break 'anchors;
                }
            }
        }
        let Some(anchor) = anchor else { continue };

        let present = content_df.contains_key(&anchor);
        if !present {
            anchor_missing_from_df += 1;
        }
        let d = content_df.get(&anchor).copied().unwrap_or(0);

        raw_total += 1;
        if d == 1 {
            raw_df1 += 1;
        }

        // Null: exact-df candidate set, exactly as shipped.
        let target_df = d;
        let mut cands: Vec<&String> = content_df
            .iter()
            .filter(|(c, dd)| {
                **dd == target_df
                    && c.as_str() != anchor.as_str()
                    && !own.contains(c)
                    && masked_eligible(c, item)
            })
            .map(|(c, _)| c)
            .collect();
        cands.sort();
        let had = !cands.is_empty();
        let e = by_df.entry(d).or_insert((0, 0));
        e.0 += 1;
        if had {
            e.1 += 1;
        }
        if had {
            null_total += 1;
            let nd = content_df.get(cands[0].as_str()).copied().unwrap_or(0);
            if nd == 1 {
                null_df1 += 1;
            }
            if d == 1 {
                df1_with_null_cand += 1;
            }
        } else {
            skipped += 1;
        }
    }

    println!("corpus: {} items", items.len());
    println!();
    println!("RECOMPUTED from the same selection rules (public APIs only):");
    println!("  Raw  total={raw_total:<6} seeds_with_df1={raw_df1}");
    println!("  Null total={null_total:<6} seeds_with_df1={null_df1}   skipped={skipped}");
    println!();
    println!("Opus's bound asserts: Null.df1 <= Raw.df1, and specifically");
    println!("  Null.df1 == #{{anchor df==1 AND a null candidate existed}}");
    println!("  that count, computed here : {df1_with_null_cand}");
    println!("  Null.df1 as recomputed    : {null_df1}");
    println!();
    println!(
        "anchors absent from content_df entirely (target_df would be 0, so NO null\n\
         candidate can ever match and the item is skipped): {anchor_missing_from_df}"
    );
    println!();
    println!("anchor df -> (anchors, of which a null candidate existed):");
    for (d, (n, had)) in by_df.iter().take(15) {
        println!("  df={d:<4} anchors={n:<6} null_measured={had}");
    }
}
