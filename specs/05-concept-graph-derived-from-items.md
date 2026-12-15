# Spec: concept graph v2 — derive from live items, correct extraction, bounded size
#: depends=- status=- block=-

**Project**: `/projects/amem`
**Phase**: 5 — the concept graph becomes a derived view of `ITEMS`
**Depends on**: spec-05 stage 0 (`dc54241`, the disable flag)
**Register**: closes **C44** (removal never wired), **C46** (disabled writes leave
missing nodes), **C43** (1.3 GB whole-file JSON), and the C45 finding that the
graph has no readers.

## Overview

The concept graph is a *derived index over live item text*. Today it is not
treated as one, and that single mistake produces every defect we found:

- it is loaded from a JSON snapshot that **nothing rebuilds** (`ConceptGraph::load`
  reads the file, `graph.rs:107`);
- **removal is never wired** — `ConceptGraph::remove_item` is correct and called
  only from its own unit test (**C44**), so archived/merged/decayed items keep
  contributing edges forever;
- **writes made while the graph was disabled are never indexed** (**C46**,
  proven live), so re-enabling yields a graph that does not know about items that
  exist;
- extraction builds an **O(|C|²) clique** over unigrams ∪ bigrams, and the
  stoplist is 54 words, producing **87,120,804 edges for 1,083 live items**
  (~80,500 per item) with hubs like `2026` joined to **78% of all nodes** — a
  hairball, not knowledge (**C43**).

This spec makes the graph a *pure function of live items*: extracted by rules
that yield bounded, meaningful pairs; rebuilt from `ITEMS` on demand; and
maintained incrementally so it never lags. Size and hub problems are expected to
fall out of correct pairing, and that is **measured, not assumed** (R7).

**Nothing in this spec adds a temporal decay law of its own.** An item leaving
memory removes its concepts and edges — that is exact bookkeeping, not decay. The
graph must NOT invent an age-based weight decay: spec-03 removed `timestamp`-
driven decay from the item layer precisely because it measured last *write*
rather than last *use*; duplicating that mistake one level down would create two
divergent laws and two clocks for the same knowledge. Recency, if wanted, belongs
at query time (like spec-03's `query_decay_floor`), never baked into stored
weights.

## Requirements

### Functional

**R1 — Extraction returns a position-ordered sequence plus a set.**

`extract_concepts(content, tags) -> Vec<String>` currently returns a *deduplicated
set* whose order is non-deterministic (`HashSet` iteration), so no positional
relation survives it. Introduce an internal ordered form and keep the existing
function as the set view, so both exist:

```rust
/// Position-ordered, deduplicated-in-sequence concepts: what a sliding window
/// needs. Bigrams sit at the position of their first token; a bigram and its
/// constituent unigrams are therefore adjacent, which is what makes
/// bigram→unigram containment fall out of a window for free.
pub fn concept_sequence(content: &str, tags: &[String]) -> Vec<String>;

/// Unchanged public contract: the deduplicated set (now derived from the
/// sequence, so ordering is defined by first appearance rather than by
/// `HashSet` iteration).
pub fn extract_concepts(content: &str, tags: &[String]) -> Vec<String>;
```

`extract_concepts` must keep working for its two existing consumers
(`conflict.rs:28`, `consolidate.rs:14`) with **no change at their call sites**.

**R2 — Shape filter, applied before stopwords.**

Drop any token that is:

- entirely digits (`2026`), or
- contains **three or more** digits (`15t14`, `91d59f`), or
- hex-like and at least 6 characters (matches `[0-9a-f]{6,}` after lowercasing —
  catches `91d59f_turn`, `2026_16t03` fragments).

This is the load-bearing token change: the measured top hubs include `2026`
(105,132 edges) and the normalisation experiment promoted timestamp/hash
fragments (`15t14`, `2026_16t03`, `91d59f_turn`) because they are *rare*, not
because they are meaningful.

**R3 — Stoplist grows to a closed-class English list; domain words stay.**

Extend `STOPWORDS` (~54 → ≥140 entries) with closed-class English words
(articles, pronouns, prepositions, conjunctions, auxiliaries, common adverbs).
**Do NOT add domain words** (`model`, `spec`, `test`, `agent`, `user`, `path`,
`full`, `real`) — those are corpus facts, and suppressing them by hand would hide
real structure. They are handled by R5's max-df rule instead, which is principled
and adaptive.

**R4 — Pairing is a sliding window over the sequence, counted once per item.**

Replace the clique (`graph.rs:244-257`) with:

- window `W = 6` over `concept_sequence` output (unigrams *and* bigrams at their
  positions),
- **unordered** pairs (`a < b` by string, one entry not two),
- each pair counted **at most once per item** — so the edge weight is a *document
  co-occurrence count* (`df(a,b)`) and is directly comparable across items,
- adjacent positions naturally include bigram→constituent-unigram and
  bigram→bigram, with no special case.

**R5 — Concepts above a max-df threshold get no edges.**

At indexing time, a concept whose live document frequency exceeds **20% of live
items** is not paired (its existing adjacency is dropped). This is a
storage/stability optimisation and a structural hub retirement; it is not a
scoring rule.

**R6 — The graph is rebuilt from `ITEMS`, and removal is wired.**

- New `redb` table `META` key `concept_graph_schema` (integer). Bump to `2`.
- New function that rebuilds the whole graph from live items — used on startup and
  in tests.
- On startup with the graph enabled: rebuild when the schema key is absent or
  mismatched. **This repairs C44 and C46 by construction**, because a rebuild
  only ever sees live items.
- Every path that already removes an item from the vector index also removes it
  from the graph, capturing content *before* the item is dropped:
  `memory.rs:757` (`archive_item(key)` holds only the key — fetch first),
  `consolidate.rs:1166`, `:1308` (merge losers), `:1564` (decay eviction, where
  `item` is already in scope).
- A write performed while the graph is disabled marks the store so the next
  enabled startup rebuilds rather than trusting a stale graph. (Reuse `META`; do
  not add a second file.)

**R7 — The size claim is measured, not assumed.**

No target edge count is written into the code as a constant. R7 is an **exit
criterion** (below) that measures the real graph on the production store. The
spec's *expectation* is a large reduction — today 87,120,804 edges for 1,083
items; a window of 6 over ~124 concepts per item (a measured lower bound) projects
to ~1.6 M directed edges, ~54× fewer — but the number that matters is the one the
run prints.

### Non-Functional

- **No new dependencies.** `petgraph` stays; redb is already present. **sqlite is
  forbidden** (workspace rule).
- Graph writes stay inside the transaction that writes the item, so the graph
  cannot lag the store.
- The disabled path must remain as cheap as spec-05 made it (no load, no save).

## Architecture

```
ITEM WRITE (store_item)
  content ──► concept_sequence ──► shape filter ──► stopwords ──►
             window(W=6, unordered, once/item) ──► edge increments
             (skipped entirely when disabled)

ITEM REMOVAL (archive / merge loser / decay eviction)
  content captured BEFORE the drop ──► decrement same pairs ──► prune 0-weight

STARTUP (graph enabled)
  META[concept_graph_schema] == 2 and not stale?  ── yes ──► load
                                                   └─ no ───► REBUILD from ITEMS
                                                              (drops phantoms,
                                                               creates missing
                                                               nodes)
```

## TDD Contract

| Test Name | Input | Expected Output |
|---|---|---|
| `shape_filter_drops_numeric_and_hex_tokens` | `"2026 15t14 91d59f_turn scheduler"` | concepts contain `scheduler`; contain none of `2026`, `15t14`, `91d59f_turn` |
| `concept_sequence_is_position_ordered` | two calls on the same text | identical vectors, in the same order (not `HashSet` order) |
| `a_bigram_is_adjacent_to_its_constituents` | `"process pooling agent"` | `process_pooling` sits next to `process` / `pooling` in the sequence |
| `window_pairs_are_unordered_and_counted_once_per_item` | one item, repeated identical content | each unordered pair weight `== 1` |
| `pair_count_is_linear_in_item_length` | synthetic item of 100 concepts | pair count `<= 100 * 6`, not `~10_000` |
| `a_concept_above_max_df_gets_no_edges` | 10 items, token in 5 of them (>20%) | token has zero incident edges |
| `rebuild_from_items_equals_incremental_maintenance` | build by insert+archive+merge, then rebuild from `ITEMS` | node and edge multisets **identical** |
| `an_archived_item_leaves_no_edges` | insert pair, archive one, rebuild | its exclusive concept absent; shared edge weight decremented |
| `an_item_written_while_disabled_is_present_after_rebuild` | write with graph off, enable, rebuild (C46) | its concepts are present |
| `rebuild_drops_edges_from_a_previously_archived_item` | insert, archive, rebuild (C44) | no edge references the archived item's exclusive concept |
| `extract_concepts_contract_is_unchanged` | all existing `graph.rs` tests | still pass, unmodified |

## Exit Criteria

```bash
# R1: both forms exist and the old contract holds
grep -q "pub fn concept_sequence" crates/core/src/graph.rs
grep -q "pub fn extract_concepts" crates/core/src/graph.rs
cargo test --quiet --all-features -p agent-memory-core --lib graph:: 2>&1 | grep -qE "^test result: ok\. [1-9]"

# R2: the shape filter is real
cargo test --quiet --all-features -p agent-memory-core --lib shape_filter_drops_numeric_and_hex_tokens 2>&1 | grep -qE "^test result: ok\. [1-9]"

# R3: the stoplist actually grew
[ "$(python3 -c "import re;s=open('crates/core/src/graph.rs').read();i=s.find('static STOPWORDS');j=s.find('];',i);print(len(re.findall(r'\"([a-z]+)\"',s[i:j])))")" -ge 140 ]

# R4: window pairing, not the clique
cargo test --quiet --all-features -p agent-memory-core --lib pair_count_is_linear_in_item_length 2>&1 | grep -qE "^test result: ok\. [1-9]"
! grep -q "for j in 0..indices.len()" crates/core/src/graph.rs

# R5: structural hub retirement
cargo test --quiet --all-features -p agent-memory-core --lib a_concept_above_max_df_gets_no_edges 2>&1 | grep -qE "^test result: ok\. [1-9]"

# R6: rebuild exists and equals incremental maintenance (the test that would have caught C44)
cargo test --quiet --all-features -p agent-memory-core --lib rebuild_from_items_equals_incremental_maintenance 2>&1 | grep -qE "^test result: ok\. [1-9]"

# C44 + C46 closed
cargo test --quiet --all-features -p agent-memory-core --lib an_archived_item_leaves_no_edges 2>&1 | grep -qE "^test result: ok\. [1-9]"
cargo test --quiet --all-features -p agent-memory-core --lib an_item_written_while_disabled_is_present_after_rebuild 2>&1 | grep -qE "^test result: ok\. [1-9]"
cargo test --quiet --all-features -p agent-memory-core --lib rebuild_drops_edges_from_a_previously_archived_item 2>&1 | grep -qE "^test result: ok\. [1-9]"

# remove_item is now actually called from production paths (C44)
[ "$(grep -rn 'remove_item' crates/core/src/consolidate.rs crates/core/src/memory.rs | grep -c 'graph')" -ge 1 ]

# no temporal decay law was added to the graph
! grep -qi "half_life\|decay" crates/core/src/graph.rs

# R7: MEASURED size on the real store (record the number; no constant in code)
grep -q "concept_graph_schema" crates/core/src/store/redb_store.rs crates/core/src/graph.rs

# gates
cargo test --quiet --all-features 2>&1 | grep -qE "^test result: ok"
[ "$(cargo clippy --workspace --all-targets 2>&1 | grep -cE '^warning|^error')" -le 29 ]
[ "$(cargo fmt --all -- --check 2>&1 | grep -c '^Diff in')" -le 161 ]
```

## Guardrails

- Do NOT add a temporal half-life, decay multiplier, or age-based edge weighting
  to the graph. Removal is by item lifecycle; hub suppression is structural
  (max-df), never temporal.
- Do NOT add a dependency (no sqlite, no new graph crate). redb + petgraph only.
- Do NOT change `extract_concepts`'s signature or the two call sites in
  `conflict.rs` / `consolidate.rs`. Those feed the duplicate-merge Jaccard proxy:
  extraction changes WILL change merge behaviour, so the existing merge tests are
  the guard and `merge_similarity_threshold` (0.95) must be re-checked, not
  silently assumed still correct.
- Do NOT delete `concept-graph.json`. Retire it with `mv` (the deletion ban).
- Do NOT hardcode domain words into the stoplist.
- Do NOT make the disabled path do any graph work.
- Do NOT write a target edge count into the code; measure it (R7).
