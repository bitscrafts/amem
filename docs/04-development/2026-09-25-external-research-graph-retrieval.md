# External research — graph-assisted retrieval, and what it says about amem's concept graph

> **Status: analysis (dated record).** Kept for provenance; it describes the state at its own date, not the current system — see `docs/INDEX.md` for the catalogue and `HANDOFF.md` for current state.

**Date**: 2026-09-25
**Author**: orchestrator (claude), while the user slept
**Purpose**: ground the re-plan of the concept-graph lane in the 2025–2026 literature,
and check our own conclusions against it. No code. Feeds the opus re-plan review.

---

## 0. Why this document exists

Tonight the concept graph was switched off (commit `5e790c8`, register C92–C94) on
this basis:

- the cost figure was stale by 10× (C92: ~64 MB, not 1.5 GB), and
- the lane measured 5.7% on a **corrected** instrument (C93 fixed a seed-ranking bug).

The user then pushed back, correctly: *"the initial idea is our solution act as a graph
RAG helping in our queries! our initial idea persists! whats missing to have the graph
running in our implementation?"*

This document is the answer to that, from outside. It is deliberately blunt about what
the field has and has not shown.

---

## 1. The decisive external result: entity graphs often LOSE to flat retrieval

**Selective Forgetting: A Graph-Based Memory Framework for Long-Term LLM Agents**
(Rusu, Khanzadeh, Alalfi; arXiv:2608.28978, 29 Aug 2026).

They evaluate the core assumption *directly* — the same assumption amem's graph rests on:

> "Knowledge graphs have been proposed as a structured alternative to flat retrieval-augmented
> generation for long-term agent memory, on the assumption that representing conversations as
> entities and relations improves recall. **We evaluate that assumption directly.**"

Result on LongMemEval, matched candidate-generation budget of five retrieval roots:

| | token F1 |
|---|---|
| entity-relation graph, two-hop subgraph | **0.417** |
| flat vector baseline | **0.468** |
| paired bootstrap over 500 questions | Δ = −0.050, 95% CI [−0.085, −0.016] |

The gap is **widest exactly where a memory system is supposed to win** — questions
requiring a specific prior turn — where judged correctness falls from **0.911 to 0.607**.
Their diagnosis is the valuable part:

> "suggesting that **decomposing a turn into entities discards the surface form** these
> questions depend on."

Their forgetting module, by contrast, worked: applied once to a 27,021-node graph it
removed 9.8% of nodes with token F1 unchanged (+0.001).

**What this means for amem.** This is the strongest single piece of evidence available,
and it is *against* entity-graph decomposition as an unmixed win. Two readings matter:

1. It is an **entity/relation** graph (LLM-extracted typed nodes) — not our lexical
   token co-occurrence graph. So it does not refute our design; it refutes the
   *other* design (the "stage 6 / different artefact" entity graph our own review
   already deferred).
2. The mechanism it identifies — **discarding surface form** — is a concrete failure
   mode we can test against, and it favours keeping the *original text* reachable
   rather than making the graph the sole carrier of meaning.

The authors themselves bound it: *"these results characterise this extraction-based
pipeline rather than graph-structured memory in general."*

---

## 2. GraphRAG generally underperforms vanilla RAG except in specific regimes

**When to use Graphs in RAG: A Comprehensive Analysis for Graph Retrieval-Augmented
Generation** — GraphRAG-Bench (Xiang et al., arXiv:2506.05690; v1 Jun 2025, v3 Feb 2026).

> "Despite its conceptual promise, recent studies report that **GraphRAG frequently
> underperforms vanilla RAG on many real-world tasks**."

Their headline quantification of the *upside*:

> "While graph retrieval improves reasoning depth by **only 4.5%** on HotpotQA's
> multi-hop questions, it introduces **2.3× higher latency** on average."

And the reason existing benchmarks could not see the value:

> "current benchmarks lack tasks that explicitly require such synthesis, reducing
> 'multi-hop' queries to sequential fact retrieval within narrow contexts"

Their conclusion (from the abstract): graph structures help when the task needs
**hierarchical knowledge retrieval and deep contextual reasoning** — i.e. genuinely
relational, corpus-wide questions — and not on ordinary fact lookup.

**What this means for amem.** Our corpus is an engineering log: mostly *factual* recall
("what was the C44 defect", "which commit fixed the deploy"). That is the regime where
the literature says graphs do **not** help. This independently corroborates our measured
5.7% — and it reframes the question: **the lane may be aimed at the wrong query class.**
If anything is worth building, the literature points at the *global/thematic* mode
(corpus-wide synthesis), not local query expansion.

---

## 3. Where the graph idea IS working: dual-level, incremental, and cheap

**LightRAG** (Guo et al., arXiv:2410.05779, EMNLP 2025 Findings) — the strongest
practical counter-example, and structurally the closest to a workable design:

- **Dual-level retrieval**: *low-level* matches query keywords to **entity** nodes and
  walks their one-hop neighbours; *high-level* matches to **relation/theme** edges and
  concatenates connected entities. Both are fused with vector search.
- **Incremental updates as graph union + dedup** — no community recomputation. This is
  the property that makes it viable on a corpus that changes daily.
- Reported **94–98% cost reduction** versus Microsoft GraphRAG.
- Ablations: removing the high-level half hurts broad-synthesis queries; removing the
  low-level half hurts entity-specific precision. Keeping the graph but **dropping the
  original text does not hurt and sometimes improves** results.

**Honesty check, from a critique piece** (pebblous.ai, graph-quality report):
> "LightRAG's reported performance drops from a 72% to **48% win rate** (a 24-point
> decline) **once evaluation bias is corrected**"

So even the best-case numbers are soft, and should not be taken as a target.

**Known unfixed weakness**: "LightRAG's entity merging is exact-key only. 'Donald J. Trump'
and 'Donald Trump' become two nodes" (open issues #1323/#1631/#2528, no shipped fix).
Relevant because amem's graph has the same property for tokens.

---

## 4. PPMI over raw co-occurrence is the standard fix — and this is textbook

**BlueGraph literature-exploration tutorial** (BlueBrain) documents exactly our situation,
on scientific text:

> "We observe that 'glucose' and 'lung' share a lot of the closest neighbors by raw
> frequency... we notice that 'glucose' and 'blood' co-occur the most with the terms that
> are simply the most frequent in our corpus, such as 'covid-19' and 'diabetes mellitus'.
> (Closest inspection of the distribution of weighted node degrees suggests that the
> network contains **hubs**...). To account for the presence of such hubs, we use the
> mutual-information-based scores... They **'balance' the influence of the highly connected
> hub nodes**."

`PPMI(x,y) = log2( p(x,y) / (p(x)p(y)) )`, `NPMI = PPMI / -log2 p(x,y)`.

A 2026 engineering account (Spectral Graph Embeddings / "Bridging-word-embedding")
states the mechanism plainly:

> "**Raw adjacency weights are biased toward high-degree hub nodes.** To normalize this
> graph, we compute Positive Pointwise Mutual Information (PPMI)... In network science,
> this transformation is analogous to computing **modularity matrices** on graph edges —
> measuring how much more frequently two vertices connect than expected by random chance
> under a null independence model."

And the known PPMI failure mode, which our own 2026-09-22 experiment already hit
(it promoted `15t14`, `2026_16t03`):

> "PMI's tendency to **over-weight co-occurrences involving low-frequency words**...
> a chance co-occurrence between two rare words that each occur only once in a large
> corpus will result in an exceedingly high PMI."

→ Hence the Pantel & Lin **δ discount** in our design, and a **min-support ≥ 2** rule.
Both are already specified in our 2026-09-22 review; neither is implemented.

**Independent corroboration that PPMI+pruning repairs a weak graph** (arXiv:2608.05724,
Sparse PPMI Graph Averaging): replacing raw counts with a PPMI graph and pruning each row
to top-K=50 moved a baseline from **19.4% ± 0.7 to 30.7% ± 2.9** — a mean gain of 11.3
points. Their caveat also applies: results were exploratory, not held-out.

---

## 5. The agent-memory literature says our bottleneck is elsewhere

**"Your Agent Doesn't Have a Memory Problem. It Has a Recompute Problem."** — names a
split that describes amem precisely:

| family | examples | optimization target |
|---|---|---|
| Graph-RAG **indexers** | LightRAG, MS GraphRAG, nano-graphrag | answer comprehensiveness on long documents |
| Agent **memory systems** | Mem0, Letta, Zep/Graphiti, Cognee | p95 retrieval latency, per-turn token budget |

> "These look interchangeable in marketing copy. **They are not.** Plug an event stream
> into MS GraphRAG and you'll recompute Leiden communities on a corpus that turns over
> hourly — the cost goes to the moon. Plug a 500-document research corpus into Mem0 and
> you'll get a flat list of extracted 'facts' that's useful for chat continuity and
> useless for sensemaking."

**amem is an agent memory system with an indexer's graph bolted on.** That is the
structural diagnosis of the whole episode: we took the *indexer* artefact and asked a
*memory-system* question of it.

**RecMem** (Dai et al., arXiv:2605.16045, ACL 2026 Findings) — the most directly
actionable paper for us:

> "existing memory systems invoke LLMs to process every incoming interaction for memory
> extraction, and such an **eager memory consolidation** scheme leads to substantial token
> consumption."

Their fix: buffer raw interactions in a cheap "subconscious" layer; **invoke the LLM only
when recurrence is observed** (a new unit finds ≥ θ semantically similar predecessors).
Then produce episodic summary + semantic refinement. Result: **up to 7.8× lower
construction cost, and higher accuracy than Mem0 / A-Mem / MemoryOS** on LoCoMo and
LongMemEval-S.

They explicitly note the higher memory layers *"can also adopt alternative structures
(e.g. knowledge graph)"* — i.e. their recurrence gate is orthogonal to the graph question.

**Why this matters here**: our own research doc (2026-09-20) independently identified the
same gap — `plans_merged = 0 for 25 runs`, `lint_issues` 0 → 763 never actioned, "detector
works; nothing downstream does". RecMem is external validation that the *manage* half, not
retrieval, is where the value is. Note also: our corpus is *mostly activity rows*
(measured tonight: 54 activity/bookkeeping of 1187 items by key prefix — the dominant
`amem-hold` bucket is 249). Recurrence-gating the LLM is directly applicable.

---

## 6. Practical guidance that contradicts one of our choices

**HydraDB, on graph traversal latency** — worth reading against our `max-df` retirement rule:

> "Treat **high-degree nodes as modeling and query-planning concerns** rather than applying
> a universal edge-count threshold."

> "Start from selective, indexed entities rather than scanning for a broad match before
> traversal. Bound traversal depth and constrain relationship types, directions, and result
> counts."

Our design does the opposite of the second point in one place — `expand_query` seeds from
the *query's* concepts and walks outward with a per-seed cap of 20 chosen by raw weight —
and does the first with a universal `df_cap`. The literature's advice is to solve it at
scoring/query-planning time (which is exactly PPMI) rather than by a hard threshold.

**LeSeGR (Lexical-Semantic Graph Retrieval)** likewise: efficiency is sustained
*"by restricting propagation to small subgraphs around query-induced seeds"* — supporting
rare-seed + bounded traversal, and noting that adaptive/domain-aware pruning is still open.

**Sequential Query Expansion using Concept Graph** (Balaneshinkordan & Kotov) is direct
prior art for the lane, and its feature list is a useful checklist of what we are NOT
doing: concept quality score, **node degree**, **avg number of paths between the candidate
and query concepts**, **avg co-occurrence with ≥2 query concepts**, and **mutual
information** — and crucially it *stops expanding* on a decision criterion rather than
taking a fixed top-k.

---

## 7. Synthesis: what the field says is MISSING in amem

| # | Missing piece | Evidence | Status in our plan |
|---|---|---|---|
| M1 | **PPMI scoring with δ + min-support 2** | BlueGraph, 2608.05724, standard practice | Specified 2026-09-22 "stage 3" — **never built** |
| M2 | **Rare-seed selection (df ≤ 5% of N)** | LeSeGR, our own 09-22 review | Specified — **never built** |
| M3 | **Third RRF lane, never embedded** | our review; avoids the centroid-drag defect | Specified — **never built** |
| M4 | **A query-class decision** — local fact vs global/thematic | GraphRAG-Bench: graphs help hierarchical/global, not fact lookup | **Absent from our plan entirely** |
| M5 | **Recurrence-gated consolidation** | RecMem: 7.8× cheaper, higher accuracy | **Absent**; our consolidate is unconditional |
| M6 | **Surface-form preservation** | 2608.28978: entity decomposition discards what questions need | Relevant to any entity-graph step |
| M7 | **Evaluation on our own query mix** | GraphRAG-Bench's central lesson; our corpus is fact-recall heavy | We have LOO only |

---

## 8. What this document does NOT establish

- No claim that the **lexical** (token co-occurrence) graph can or cannot beat BM25 on our
  corpus. The 2608.28978 negative result is about an **entity** graph; the transfer is
  plausible but not proven.
- No measurement of PPMI on *our* graph. That is exactly the build-then-measure step.
- **LightRAG's corrected win rate is 48%** — quoted only to prevent it being used as a
  target.
- Our own 5.7% LOO figure remains the only number measured on our corpus, with a corrected
  instrument, and it is still low.
