# Memory-quality evaluation — the measurement harness

**Status**: current as of 2026-09-22 (commit `268c0e7`)
**Applies to**: `/projects/amem`, `crates/core/src/eval.rs`

## Why it exists

Every ranking, decay and consolidation decision in amem is a *plausible* choice
that has never been measured. The clearest case: the concept graph cost 1.46 GB
of disk and 9–12 minutes a night while having **no production reader at all**.

The problem is not a shortage of mechanism — it is a shortage of **measurement**.
Without a harness, a change that makes retrieval *worse* is indistinguishable
from one that makes it *better*, and every further change is faith. This is the
gate the other stages (condense-before-evict, synthesis, supersession) depend on:
building more mechanism on an unmeasured base just adds surface.

## The premise that had to be discarded

The planned design (register C24b / C39 stage 4) was:

> "mine `workspace/activity` for free (query, key-used) pairs"

That signal **does not exist**, and this was established by measurement, not
argument (register **C52**):

| claim | measured |
|---|---|
| activity records hold (query → key) pairs | ✗ they record that a turn happened, never which key a search returned |
| the query log is user questions | ✗ of **32** `$GATE_DIR/<task>.query` files, **28 are internal prompts** (skill-review, cron brief) |
| the log is diverse | ✗ **28 of 32 are byte-identical duplicates** |

A naive mine would have produced a "regression set" consisting mostly of the
agent's own boilerplate. So the harness is **label-free by necessity**.

## Measure 1 — the no-loss probe

For every item, build a query from the item's **own rarest terms**, and ask
whether the item comes back.

```
for each item:
    terms = rarest_terms(item, df_over_corpus, n=3)
    results = retrieve(terms.join(" "), k=10)
    HIT         if item.key in results
    SIBLING     if another key from the same family is present
    UNREACHABLE if neither
```

An item that cannot be found by a query derived from **itself** is *stored but
unreachable* — precisely what `docs/ops/KNOWLEDGE-PRESERVATION.md` ("knowledge is
not lost, ever") forbids, and which was **untestable** before this existed.

Design decisions that matter:

- **Terms come from the key and tags, not the content.** A key is authored, short
  and names the thing, so it is what a person would search for; content would
  flood the query with prose.
- **Rarity is the point.** A term present in every item cannot discriminate.
  `rarest_terms` sorts by document frequency, ties by length (longer = more
  specific), then alphabetically — deterministic, so the harness never flakes.
- **Compound identifiers stay whole.** `bind_addr` is one term, never `bind` +
  `addr`. Measured: `bind_addr` reached its own item; `addr` did not. Splitting a
  specific identifier into two common words is how an item becomes unreachable by
  its own vocabulary.
- **SIBLING is not loss.** Ledger noise produces many same-family rows; finding
  one of them means the family was reachable. Scoring that as loss would drown
  the real signal.
- **Skips are counted.** An item with no usable terms is reported in
  `NoLossReport::skipped`, never silently dropped — a silent skip could hide a
  whole class of unreachable items.

### What it measured on the live store (2026-09-22)

Full corpus, 1509 items, 1205 probed (304 skipped as API errors):

```
HIT          918   76.2%
SIBLING      146   12.1%
UNREACHABLE  141   11.7%
mean hit rank 3.10
```

**135 of the 141 unreachable had a compound-identifier query** — and the root
cause was then confirmed by mechanism, not correlation (register **C53**):

```
fulltext.rs:159   QueryParser::for_index(&index, vec![content_field])
```

**BM25 searches the CONTENT field only.** The key is stored in the tantivy
document but never searched, so a term that appears only in an item's key — like
`agent-memory-containerfile` — can never match. Direct evidence: those terms are
**absent from their own content** (only `agent`/`memory` are present), so no
analyzer tweak could help; the term is not in the indexed field at all.

A **second, distinct** mechanism also exists: a term can match **alone** but lose
the **combined** query. `state-db-corruption-recovery` hits alone and misses
inside `'state-db-corruption-recovery ops hermes-host-optimization'`; joining with
`+` instead of a space recovers it. That is OR-semantics **dilution** in
`QueryParser` — a different defect with a different fix.

**Fix (a) APPLIED AND MEASURED 2026-09-22** (commit `905c1b3`): a `key_terms`
field now carries the key and is searched alongside content.

```
before (content only)   141/1205 = 11.7% unreachable   mean rank 3.10
after  (key_terms)       90/1209 =  7.4% unreachable   mean rank 2.28
```

**Fix (b) TRIED AND REJECTED.** AND-first (require all terms, then fill from an OR
pass) was intended to stop rare-term dilution. It changed nothing (7.6% → 7.7%):
requiring all terms **excludes** the items it was meant to recover — a target
matching only the rare term fails the strict pass, and once `k` items match all
terms the slots fill and the relaxed pass never runs. It trades dilution for
exclusion. Reverted; a test now pins the dilution as a **known open limitation**
(8 cases: rarest term hits alone 6/8, combined query 0/8).

**A real bug was found BY an invalid measurement.** Reindex detection keyed on
`meta_path.exists()`, so a data dir whose `fulltext/` held no index was treated as
current and served an **empty index at health 200** while keyword search returned
nothing — the same "looks healthy, does nothing" class as the backup script that
exited 0. The bad measurement (15.3% "unreachable", plus a missing rebuild log
line) is what exposed it. Detection is now schema-based.

**Fix (c) APPLIED 2026-09-23** (commit `25c454a`): `index_item` now indexes TAGS
into the same `key_terms` field. Measured: tags appeared in NO field, so 152 of 210
unreachable items had a query term that was **unsearchable by construction**. Tag
indexing verified working — tag-only terms now find their items **10/10**, up from
4/10 (the earlier 4 were coincidence: tag terms that happened to appear in content).

```
baseline (content only)   11.7% unreachable   mean rank 3.10
+ key_terms (a)            7.4%               mean rank 2.28
+ tags (c)                 7.1%               mean rank 2.36
```

**The residual is a RANKING problem, not a missing field** (C55). Over 206 items:
**0** have all query terms matching alone, **168** have some, **38** have none —
but every unreachable item is **live** and some are findable by a wider search.
These are heavily-tagged global-scope items whose terms are shared with hundreds of
others and which rank below the k=10 cut. The next step is per-term IDF boosting,
not another field.

### Two diagnostic errors worth remembering

Both produced findings that looked solid:

1. **A route typo manufactured a finding.** I probed
   `/v1/memory/:topic/item/:key` (singular), got 404 for everything, and concluded
   *"100% of the residual are ghost catalog entries"*. The real route is
   `/v1/memory/:topic/items/*key` (**plural**). Correct route: **0 ghosts**, 80/80
   live. Always verify a route exists before reading 404s as data.
2. **A plausible mechanism is not established until the fix moves the metric.**
   I treated combined-query misses as evidence of dilution; the AND-first fix then
   changed nothing, because the real cause was field-level. Both errors are why the
   harness reports by *mechanism* rather than by correlation.

**Do NOT read the 11.7% as ranking loss.** Reachability is the prerequisite, and
the probe **over-counts loss for this class deliberately**: it queries the key
vocabulary, so an item reachable only through content prose reads as unreachable.
The finding is that `KNOWLEDGE-PRESERVATION.md` ("knowledge is not lost, ever") is
violated *in practice* for these items, even though their bytes are safely
stored.

#### Earlier sample (12 items), before the full run

```

```
90% hit · 2% sibling · 8% unreachable
mean hit rank 3-4
```

**Every unreachable miss had a compound-identifier query** (`bind_addr`,
`orch_request_timeout`, `rs-embedded-crates`). That is a **tokenizer/BM25**
signal, not a ranking one — which is exactly the kind of actionable finding the
harness exists to produce, and it could not have been guessed.

## Measure 2 — the importance-shuffle control

Re-rank the same candidate set with importance shuffled (deterministic FNV-1a
hash of the key, so it never flakes) and compare the orderings.

It answers one question: **is the importance multiplier doing any work?** If
shuffling importance leaves the ordering intact, importance is **inert** for
retrieval and no amount of tuning it can matter. That is a control, not a metric
— it has no "good" value.

### Known limitation

`top_k_overlap` is **trivially N when `k >= items.len()`**: "top-k" is then the
whole set, so its overlap with itself is N however the order changed (measured:
k=8 of 8 → overlap 8, rank correlation 0.024). Overlap only carries information
for `k < N`. `inert` therefore consults the **rank correlation** as well, and the
limitation is documented on the field.

## Using it

```rust
use agent_memory_core::eval::{no_loss_probe, document_frequencies, importance_shuffle_control};

// No-loss probe against any retriever you supply:
let df = document_frequencies(&items);
let report = no_loss_probe(&items, 10, 3, |query, k| my_retrieve(query, k));
println!("unreachable: {:.1}%", report.unreachable_rate() * 100.0);
for r in &report.results {
    if r.outcome == ProbeOutcome::Unreachable {
        println!("  {}  q={:?}  got={:?}", r.key, r.query, r.returned);
    }
}
```

The retriever is **injected**, not called directly, for two reasons: the harness
stays testable with no store, and two retrieval configurations can be probed side
by side — which is how a ranking change gets compared.

## What this is not

Not a benchmark against external memory datasets (LoCoMo, LongMemEval). Those
need labels and a frozen corpus; this must run against the **live** store after
every change. It is a **regression detector**, not a leaderboard.

## Honest limits

- It measures **reachability**, not **usefulness**. An item can be reachable and
  still be the wrong answer. Ranking quality needs judged results, which this
  cannot supply without labels.
- `SIBLING` classification is heuristic (same key family). It prevents ledger
  noise from swamping the signal, but it can also mask a genuine miss whose
  sibling happens to rank.
- The probe's ceiling is the corpus's own vocabulary: if an item's key and tags
  are pure stopwords, it is skipped rather than measured.
