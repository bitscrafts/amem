# The concept graph — a derived view of items

**Status**: current as of 2026-09-22 (spec-05, commit `c833e5d`)
**Applies to**: `/projects/amem`, `crates/core/src/graph.rs`

## The one rule

**The concept graph is a derived index over live item text. It is not a store.**

Everything below follows from that sentence. If the graph is ever treated as a
store — something to save, load, and trust — it drifts, grows, and lies. That is
not a hypothetical: it is what happened, and this document records what the
defects were so the same shape is not rebuilt later.

## What it is for

Its single job is **recall on vocabulary mismatch for corpus-specific terms** —
`pidag`, `lnx`, `C39`, `amem-hold` — words the embedding model has never seen, so
vector similarity cannot bridge them. For common words the embedder already does
better, and the graph should stay silent.

It is **not** a topic model, not an entity graph, and not a knowledge base. A
graph that is itself knowledge (LLM-extracted entities with typed relations) is a
*different artifact* with different storage and a different lifecycle.

## How it is built

Every time the process starts, and never from a file:

```
for each live item in ITEMS:
    concepts = concept_sequence(content, tags)
    pairs    = window_pairs(concepts)      # WINDOW = 6, unordered, once per item
    for (a, b) in pairs where neither a nor b is a retired hub:
        edge(a, b).weight += 1
```

`edge.weight` is therefore a **document co-occurrence count**: the number of live
items containing both concepts. It is directly comparable across items, and it is
`df(a,b)` in the retrieval-science sense.

### Extraction (`concept_sequence`)

1. Concatenate content and tags; tokenize on non-alphanumerics; lowercase.
2. **Shape filter** — drop all-digit tokens, tokens containing 3+ digits, and
   hex-like tokens of 6+ characters. This removes `2026`, `15t14`, `91d59f_turn`.
3. **Stoplist** — 164 closed-class English words. Domain words (`model`, `spec`,
   `test`, `agent`, `user`, `path`) are deliberately **kept**: they are frequent
   because the corpus is *about* them, and a hand-written list cannot keep up.
   Ubiquitous concepts are handled by the max-df rule instead.
4. Keep tokens of length ≥ 4.
5. Emit **position-ordered** concepts: each unigram at its token's position, each
   bigram at the position of its **first** token. So a bigram sits adjacent to
   its constituent unigrams.

`extract_concepts` remains as the deduplicated set view of the same sequence. It
is what `conflict.rs` and `consolidate.rs` call for their Jaccard duplicate
proxy — they never touch storage.

### Pairing (`window_pairs`)

A sliding window of 6 over the position-ordered sequence, emitting **unordered**
pairs, each **at most once per item**. Unordered because co-occurrence is
symmetric; once-per-item so the weight counts documents rather than occurrences.

This replaced an O(|C|²) clique that paired every concept with every other
regardless of distance. Measured effect on the production corpus: **87,120,804
edges → 1,008,054**, an 86× reduction.

The function is **shared by `index_item` and `remove_item`** on purpose. If the
two disagreed about which pairs an item contributes, the graph would stop being a
function of the items — which is exactly the class of defect described below.

### Hub retirement (`df_cap` / `retire_hubs`)

```
df_cap = max(8, floor(0.20 * live_items))
```

A concept above the cap is **not paired with anything new**. The absolute floor
keeps small corpora (and tests) functional; the fraction binds once the store
exceeds 40 items.

This is **structural, not temporal**: it follows the corpus, so a concept that
stops being ubiquitous is paired again. It is the principled replacement for
hardcoding domain words into the stoplist.

`retire_hubs()` is the **inverse half**, called from consolidation. Blocking on
insert is not sufficient on its own: a concept that crosses the cap part-way
through a corpus already has edges from when it was rare, and without this they
would persist forever.

Document frequency is tracked in `GraphInner::df` because it is **not recoverable
from the graph** — a retired hub has no edges by design, so its df cannot be read
back off its adjacency.

## Storage and lifecycle

- **Held in memory** (`petgraph`, guarded by an `RwLock`), built at startup.
- **No snapshot file.** `concept-graph.json` is not written. It used to be
  1.46 GB of JSON reserialised on **every commit** — the reason a consolidation
  pass took 9–12 minutes — and it was read back by nothing.
- `ConceptGraph::load` still exists but is reached **only from a test**. Loading
  is the old model; do not reintroduce it on the write path.
- Cost at startup for ~1,100 items: **seconds**, ~30 s measured.

## Defects this document exists to prevent

Every one of these was found and measured, and each is a *different* way the same
rule was broken. They are recorded because the plausible-looking fix for each one
is to reintroduce one of the others.

| id | defect | how it showed up | how it is impossible now |
|---|---|---|---|
| **C43** | Whole-file JSON rewritten per commit | 1.46 GB snapshot; 9–12 min consolidation | No snapshot file at all |
| **C44** | `remove_item` correct but called from **no production path** — only its own unit test | Archived/merged/evicted items kept their edges **forever** | Removal wired at every path that already called `vector.remove`, **and** the startup rebuild cannot resurrect them |
| **C46** | Items written while the graph was disabled were never indexed | After re-enabling, the store held an item the graph did not know about | Startup rebuilds from `ITEMS`, so holes are filled |
| **C45** | The graph had **no production reader** | 1.3 GB, ~1.5 GB RSS, 9–12 min, for **zero retrieval value** | Not fixed by itself — see "Open" below |
| **C47** | *Not a graph defect.* pi's `edit` tool refuses foreign-owned files | Half the repo was uid 1000, so the workhorse's edits were silently refused | Ownership normalised; check ownership before concluding a model cannot act |

Plus a third inflation cause, caught by the parity test: the **enrich/upsert path
indexed merged content while the old content's pairs remained**, double-counting
every enriched item. It now removes the old content and tags first.

### The invariant that makes all of this checkable

```
incremental graph  ==  rebuild_from_items(live items)
```

If any removal or write path is missing, the two differ and the test fails. This
is `a_rebuilt_graph_equals_an_incrementally_built_one` in
`crates/core/tests/integration_graph_derived.rs`. It is the test that would have
caught C44 the day it was introduced — and it did catch the enrich double-count,
on its first run, with a concrete weight of 2 where the rebuild said 1.

## Configuration

`MemoryConfig::concept_graph_enabled` (default **true**), exposed as
`--concept-graph` / `AGENT_MEMORY_CONCEPT_GRAPH`.

Note the asymmetry, because it matters operationally:

- **true** → the graph is rebuilt at startup (seconds) and used by
  `retrieve_related`.
- **false** → no rebuild, no edges, no graph work at all.

Unlike the old design, turning it **off** and later **on** is now safe: the
rebuild makes the graph a function of the items, so there is no "period the graph
was missing" to reconcile.

## Open

**The graph still has no production reader.** `retrieve_related` is the only
caller of `expand_query`, and nothing routes to it: the REST surface has no
related endpoint, the MCP search tool calls `retrieve_semantic` /
`search_with_type`, and consolidation makes no graph calls. So the graph is now
*correct and cheap*, but not yet *useful*.

Worse, the old wiring would have **degraded** retrieval if it had been reachable:
`retrieve_related` appends expansion terms to the query **string** and passes
that to `retrieve_semantic`, which **embeds** it — dragging the query vector
toward the corpus centroid.

The designed fix (opus review, `docs/04-development/2026-09-22-opus-concept-graph-design-review.txt`):

1. Score edges with **PPMI at document level** rather than raw weight, so a
   token present in ~100% of items has no neighbours *by construction*, with no
   threshold to tune.
2. Seed only on **rare** concepts (`df ≤ 5% of N`); leave common words to the
   embedder.
3. Feed the expansion into a **third RRF lane** — BM25 over the expansion terms
   alone — never appended to the primary query and never embedded.
4. Prove it before shipping: **leave-one-out lexical recovery** (label-free) —
   query with an item's two rarest concepts against a graph built without that
   item, and measure how often the item surfaces **when raw BM25 missed it**. If
   the lane does not beat raw BM25 decisively, do not ship the lane.

Until step 4 passes, the graph is an index awaiting a reader, and `retrieve_related`
should not be routed.
