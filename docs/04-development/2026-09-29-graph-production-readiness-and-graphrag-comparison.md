# What is missing for a production-ready graph, and how we compare to a generic GraphRAG

**Date**: 2026-09-29 · **Author**: orchestrator (claude) · **Status**: assessment, no code change
**Measured against**: production `0.1.0+a182a4f`, 1351 live items · G5 order-averaged **+0.375 vs +0.50 bar**

---

## 1. The short answer

**We have built a correct, cheap, well-instrumented retrieval lane — and it is the wrong KIND of graph for
the bar we set.** Compared with a generic GraphRAG (Microsoft GraphRAG / LightRAG class) we are missing
three capabilities, in order of importance:

| # | missing thing | what a generic GraphRAG has | what we have | measured effect |
|---|---|---|---|---|
| 1 | **Community detection + hierarchical summarisation** | Leiden/Louvain clusters, each summarised by an LLM into a community report; retrieval can answer *corpus-wide* questions from summaries | **nothing** — 0 community references in the entire tree | the regime where graphs beat flat RAG is exactly this one |
| 2 | **Multi-hop traversal** | walk N hops from seed entities, gather the subgraph, reason over paths | **one hop only** — union of `.items` off matched entities | our lane cannot answer "what connects X to Y via Z" |
| 3 | **Relation-aware retrieval** | match *edges/relations* as first-class retrieval targets, not just entities | matches **entities**, then returns their items; relations are display-only | the injected block carries **0 relations** in 46% of firings |

**And one capability we have that most GraphRAGs do not:** an agent that can *ask* for the graph
(`graph_lane` MCP tool + Hermes bridge tool), with the lane structurally unable to harm the base results
(`lost = 0` by construction), and `exclude_keys` so a caller gets only the increment.

---

## 2. Why this is not (only) an implementation gap — the literature says we aimed at the wrong query class

Our own research document (`docs/04-development/2026-09-25-external-research-graph-retrieval.md`) already
records the decisive external results, and they bound what any amount of engineering can win:

- **GraphRAG-Bench (arXiv:2506.05690)**: *"GraphRAG frequently underperforms vanilla RAG on many real-world
  tasks"*; graph retrieval improves reasoning depth by **only 4.5%** on multi-hop questions while costing
  **2.3× latency**. It helps where tasks need *"hierarchical knowledge retrieval and deep contextual
  reasoning"*.
- **Selective Forgetting (arXiv:2608.28978)**: entity-relation graphs scored **0.417** vs a flat vector
  baseline's **0.468** on LongMemEval — the graph **lost**, and lost worst on questions needing a specific
  prior turn (0.911 → 0.607). Diagnosis: *"decomposing a turn into entities discards the surface form these
  questions depend on."*
- **LightRAG (arXiv:2410.05779)** is the design that works: dual-level (entity + theme/relation) retrieval,
  incremental union-updates, 94–98% cheaper than MS GraphRAG — with a corrected-evaluation caveat dropping
  its win rate from 72% to 48%.

**Our corpus is an engineering log — predominantly factual lookup** ("what was the C44 defect", "which
commit fixed the deploy"). That is precisely the regime the literature says graphs do not help. Our measured
**+0.375 with a +0.50 bar** is therefore *consistent with the field*, not a failure of effort.

---

## 3. The one gap that is ours, not the literature's

Our entity quality is better than I claimed earlier tonight (measured over 10 queries / 78 entity slots):

| measurement | value |
|---|---|
| generic or placeholder entities (`Item A`, `Graph`, bare `Amem`) | **5/78 (6%)** |
| distinct entity names | 75 |
| entities named some "graph" variant | 11 |
| type distribution | CONCEPT 25, PROJECT 19, FILE 14, TOOL 13, TECHNOLOGY 5, ORG 1, METRIC 1 |

So entity extraction is *working* — this is not a junk-graph problem. The gap is structural (no communities,
no multi-hop, relations unused in retrieval), not data quality.

Two known-and-unimplemented fixes from our own 2026-09-22 review, corroborated by the literature:
- **PPMI + δ-discount + min-support ≥ 2** for the lexical co-occurrence graph (BlueGraph: raw-frequency
  hubs must be balanced; arXiv:2608.05724 measured **19.4% → 30.7%** from PPMI+top-K pruning).
- **Pantel & Lin δ** specifically to stop chance rare-word pairs (`15t14`, `2026_16t03` — already observed).

---

## 4. What "production ready" would actually require

Ranked by value per unit of work, with the honest expected payoff:

1. **Put graph-selected items into the HOOK's injection, not the ranking.** The lane already produces items
   the base search misses (measured 3.17 of 4 per query are incremental). The hook runs every turn; the agent
   does not have to choose anything; no ranking bar applies. This is the cheapest path to the graph actually
   helping the user, and it needs no new algorithm.
2. **High-level (community/theme) retrieval — the LightRAG dual-level idea, minimally.** Group entities by
   co-occurrence community, summarise each once, retrieve summaries for corpus-wide questions. This is the
   one capability that targets the regime where graphs *do* win. Cost: an offline job + storage.
3. **Multi-hop (2-hop) traversal** in the lane — walk relation edges from matched entities before unioning
   items. This is what turns "items mentioning X" into "what connects X to Y".
4. **Make relations first-class in retrieval** — match relation descriptions/themes as retrieval targets, not
   only entity names. Currently relations cost tokens they never earn.
5. **PPMI + δ + min-support** on the lexical graph (already specified; cheap; fixes known hub noise).

**If only one:** #1. It converts an existing, verified asset into everyday value without a new algorithm or a
ranking decision — and it is the difference between "the graph is reachable" and "the graph is used."

---

## 5. Honest bottom line

- **Not production-ready as a ranking lane** — G5 +0.375 vs a +0.50 bar, now measured confound-free.
- **Production-ready as an injected context source** — the lane is safe (`lost=0`), fast, feature-gated, and
  produces mostly-incremental items (3.17/4). It needs no bar to be useful there.
- **Against a generic GraphRAG we are missing the entire high-level half** (communities, summaries,
  multi-hop) — i.e. we built the *local* retrieval path and not the *global* one. LightRAG's own ablation
  says removing the high-level half specifically hurts broad-synthesis queries.
- **But the literature also says the win is small even when built** (+4.5% reasoning depth at 2.3× latency),
  and that a flat baseline can beat an entity graph outright (0.417 vs 0.468). So the correct expectation for
  #2/#3 is *modest*, and the honest reason to build them is curiosity about our own corpus, not a promised
  jump.
