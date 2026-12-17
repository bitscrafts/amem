# Prior art for indexing a codebase into amem — three decisions the literature settles

> **Status: analysis (dated record).** Kept for provenance; it describes the state at its own date, not the current system — see `docs/INDEX.md` for the catalogue and `HANDOFF.md` for current state.

**Date**: 2026-12-13 · **Project**: `/projects/amem` · **Serves**: NEED-006 (index codebases) and NEED-007 (update the subgraph)
**Trigger** (operator, verbatim): *«tome a feature do demo-repo como um exemplo, pesquise na internet!»* and *«esse subgrafo de
uma codebase deve poder ser atualizado!»*

The question is not "what is a code graph" — it is **what makes a code graph updatable**, because a graph that can only
be rebuilt whole is a dump, and a graph rebuilt whole in a service that must stay up is a new outage.

---

## 1. Stack graphs (GitHub) — file-incremental by construction

*Stack graphs: Name resolution at scale*, Creager & van Antwerpen, arXiv:2211.01224 (v3, 2023). Powers GitHub's precise
code navigation across "millions of repositories … thousands of pushes per minute".

> "**we ensure that the graph construction and path-finding judgments are file-incremental: for each source file, we
> create an isolated subgraph without any knowledge of, or visibility into, any other file in the program.** This lets
> us eliminate the storage and compute costs of reanalyzing file versions that we have already seen. Since most commits
> change a small fraction of the files in a repository, this greatly amortizes the operational costs of indexing large,
> frequently changed repositories over time."

**Why this matters more than anything else here.** It removes the problem instead of managing it: **there are no
cross-file edges to invalidate**, because cross-file resolution happens at *query* time (path-finding across per-file
subgraphs). A changed file replaces its own subgraph and touches nothing else — which is NEED-007 (b) and (c) achieved
structurally, not by careful bookkeeping.

**Cost, stated honestly**: resolution is a search, paid per query rather than per index. That is the right trade for a
service that is queried often and edited continuously. It is also how a graph stays correct without a parity test
proving it: there is no second representation to diverge.

## 2. Glean (Meta) — facts have owners, and a re-index replaces an owner's facts

*Incrementality*, glean.software/docs/implementation/incrementality. Glean indexes "code at scale" for Meta's developer
tools.

> "A *unit* is an arbitrary string … **Units do not need to be declared beforehand; a Unit exists if it is the owner of at
> least one fact.** … The indexer provides an initial mapping of facts to units … **A fact can have an arbitrary number of
> owners.**"

> "Note that we might be writing a fact that already exists in the DB; in that case we don't write the fact, but we must
> still remember the ownership mapping, because it might be adding additional owners."

**What it settles**: even in a system that *does* store cross-file facts, the update unit is explicit and the delete is
by owner. Two consequences for amem:
- every row we store must carry an **owner** (the file that declared it), or it cannot be deleted correctly later;
- ownership is a **set**, because one entity can be declared in several places (a trait impl, a re-export, a macro) —
  a single-owner column is the defect that shows up later as "deleting this file removed something still in use".

## 3. SCIP (Sourcegraph) — identity is a moniker, never a position

*SCIP — a better code indexing format than LSIF*, sourcegraph.com/blog/announcing-scip (2022). The format indexes code
navigation for Sourcegraph's precise navigation.

**What it settles**: a symbol's identity is a **human-readable, stable moniker** (scheme + package + version + descriptor
path), and the index is organised **per document**. Line ranges are attributes of an occurrence, never part of the key —
which is the same rule NEED-007 states (`repo:path::symbol_path`), and the reason a one-line edit does not orphan every
edge in the file.

## 4. The example the operator pointed at — `demo-repo` already speaks these identifiers

`demo-repo graph grep` on `demo-repo` returns qualified symbol ids:

```
{"hits":[{"file":"crates/demo-repo-graph/src/blast.rs","kind":"define","line":7,
          "symbol":"orki_graph::blast::ChangeKind"}, …]}
```

and `demo-repo graph blast --symbol` **requires that qualified form** — a bare `Blast` is rejected with
`"Blast is not defined in the working tree"` (measured 2026-12-13; two failed invocations before the shape was clear).
`crates/demo-repo-graph/src/blast.rs` then models `Blast { … }`, `Site`, `Tier`, `ChangeKind` — the reachability tiers that
answer "what does this change touch", and `graph blast` prints a pasteable `Files to modify` block (spec 98).

So the example is not only a feature to copy: **it is already the identity scheme the research says to use**, and the
gap is the store and the update path, not the analysis.

---

## The three decisions this document makes for amem

| # | decision | source | what it buys |
|---|---|---|---|
| **D1** | A symbol's identity is a **qualified path** (`repo::crate::module::symbol`), stable across edits; line and hash are attributes | SCIP, and demo-repo's own ids | NEED-007 (b): an edit moves lines without orphaning inbound edges |
| **D2** | Every stored node and edge carries an **owner file**; a re-index of a file **replaces exactly what that file owns**; ownership is a **set** | Glean | NEED-007 (a), (c), (d): a delete is exact, and a multi-declared entity is not destroyed by deleting one of its declarers |
| **D3** | **Open, and it must be decided by measurement, not taste**: materialise cross-file edges (fast queries, invalidation logic, parity test) **or** store file-isolated subgraphs and resolve at query time (no invalidation at all, slower queries) | stack graphs vs Glean — two systems at scale that chose differently | NEED-007 (e) becomes either a real gate (materialised) or structurally unnecessary (isolated) |

**The decision D3 needs before it can be made**: the query mix. If the dominant question is *"what does this diff touch?"*
once per change, query-time resolution is free and materialisation is pure risk. If the dominant question is *"show me
every caller of this symbol"* thousands of times an hour, the search cost dominates and materialisation wins. Nobody has
measured that mix in this workspace yet, and that measurement is the first task of NEED-006 — not the indexer.

## The bar, from the record

graphify indexes `demo-repo` in **4 s → 7 781 nodes / 16 487 edges** (operator decision, 2026-12-02). Any amem indexer is
measured against that, on the same tree, the same day, with both numbers printed.

---

## 5. The measurement taken today, on `demo-repo` — the bar is better than graphify's

All five graph verbs run on this tree (2026-12-13, `demo-repo` installed, worktree graph):

```
demo-repo graph build --json
  {"defs":4052,"edges":11524,"files":575,"ms":1022,"reparsed":0,"reused":575,"source":"worktree"}

demo-repo graph callers orki_graph::blast::blast --json
  {"symbol":"orki_graph::blast::blast","depth":1,"callers":[
     {"file":"crates/demo-repo-graph/src/blast.rs","line":266,
      "caller":"orki_graph::blast::tests::a_variant_constructed_through_an_alias_is_a_must",
      "how":"calls","depth":1}, …]}

demo-repo graph blast --symbol orki_graph::blast::Blast --change unknown --json
  {"symbol":"…","change":"unknown","must":[],"review":["crates/demo-repo-graph/src/blast.rs"],
   "wire":[],"prose":["docs/01-research/2026-12-06-blast-radius-and-amem.md",
                      "specs/98-a-project-graph.md", …],"protected":[],"codec":[]}
```

**Three facts that change the plan, not just the bar:**
1. **1 022 ms for 575 files, 4 052 defs, 11 524 edges** — and the recorded acceptance of 2026-12-07 measured
   552 files in **635 ms cold / 596 ms warm with zero reparse**. `reparsed: 0, reused: 575` above is the incremental
   path proving itself on demand: the work of NEED-007 is **already solved in demo-repo**, per file, with a reuse counter.
2. **`blast` already answers across code AND documentation** (`review` for code, `prose` for the specs and research
   documents that mention the symbol) — the "what does this change touch" question in its full shape.
3. **`callers` is the navigation surface NEED-005 asks amem for** (file, line, caller, `how`, `depth`) — so amem is not
   inventing a query language, it is adopting one that is already tested.

**Bar for NEED-006, replacing graphify's 4 s:** index `demo-repo` in ≤ 2× **1 022 ms**, with `reparsed` printed and
**zero on a warm tree**, and counts reconciled against `defs 4052 / edges 11524` on the same tree the same day.

## Sources

- Creager & van Antwerpen, *Stack graphs: Name resolution at scale*, arXiv:2211.01224 — https://arxiv.org/abs/2211.01224
- Glean, *Incrementality* — https://glean.software/docs/implementation/incrementality
- Sourcegraph, *SCIP — a better code indexing format than LSIF* — https://sourcegraph.com/blog/announcing-scip
- `demo-repo`: `crates/demo-repo-graph/src/blast.rs`, `demo-repo graph grep|blast` (measured on this tree, 2026-12-13)
