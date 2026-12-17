# amem — spec-31: a graph you can walk, not a list you paste
#: depends=28-the-service-states-its-phase-and-cannot-take-the-fleet-down status=ready block=-

- **Project**: `/projects/amem`
- **Priority**: the operator's own words, and they are the whole requirement:
  **«que nos serve um grafo que não conseguimos navegar?»** — a graph whose only consumer is a prompt that receives a flat
  list of entity names is decorative. Today that is exactly what exists.
- **Source**: NEED-005 in `docs/ops/QUEUE-MASTER.md`; the reference implementation is `demo-repo graph` (five verbs, measured
  working on this tree 2026-12-13); the prior art for identity and incrementality is
  `docs/01-research/2026-12-13-codebase-indexing-prior-art.md`.

## What exists today, measured

```
GET /v1/memory/:topic/graph-context?q=&k=   → { query, graph, entities[], relations[], unmatched_terms }
                                              entities: name, entity_type, description, matched_terms
                                              relations: source, target, description, strength
GET /v1/memory/:topic/graph-lane?q=&k=&hops=&relations=  → items + matched_entities + entity_count
amem entity-graph load|status                                                                    loads, reports
```

**Correction, measured on the live service 2026-12-13T23:52Z** (`q=amem&k=3` → 3 entities, 1 relation
`{source:"amem", target:"/projects/amem", strength:0.9}`): an earlier draft of this spec said `graph-context` returns
"a flat list with no edges". **It does not** — it returns a *subgraph*, entities plus their relations. The defect is not
missing edges; it is that the subgraph is **not addressable**: you cannot name a node, you cannot walk from a neighbour
you just discovered, you cannot ask for a path, and you cannot list the topics the graph holds. What is missing is
**addressing and traversal**, not edges.

There is **no** node endpoint, no path, no topic index. `:topic` is accepted and ignored
(`crates/server/src/routes/graph_context.rs:13-15`: "the entity graph has no per-topic scope"). The three specs that
designed navigation — 25 (communities), 26 (multi-hop), 27 (relations-as-targets) — were the ones spec-30 parked, which
is precisely why the graph ended up decorative.

**The reference is `demo-repo`, and it is not theoretical.** On this tree, 2026-12-13:

```
demo-repo graph build --json
  {"defs":4052,"edges":11524,"files":575,"ms":1022,"reparsed":0,"reused":575}

demo-repo graph callers orki_graph::blast::blast --json
  {"symbol":"…","depth":1,"callers":[{"file":"…","line":266,"caller":"…","how":"calls","depth":1}, …]}

demo-repo graph blast --symbol orki_graph::blast::Blast --change unknown --json
  {"must":[],"review":["crates/demo-repo-graph/src/blast.rs"],"wire":[],
   "prose":["specs/98-a-project-graph.md", …],"protected":[],"codec":[]}
```

Four properties worth copying rather than reinventing: **qualified symbol identity** (`crate::module::symbol`), a
`how` field on every edge (`calls`, `contains`, `imports`), `depth` on traversal results, and the answer spread across
code *and* prose.

## Requirements

- **R1 — node.** `GET /v1/graph/node/{name}?depth=0` returns the node (kind, the items that mention it, degree) and, at
  `depth≥1`, its neighbours with the edge (`how`) and the weight, plus the item keys behind each edge. 404 only when the
  entity genuinely does not exist — an entity that exists with zero edges is a 200 with `"neighbours": []`.
- **R2 — path.** `GET /v1/graph/path?from=&to=&max_hops=` returns the shortest path, the hop count in the body, and an
  explicit `"found": false` (200, not 404) when no path exists within `max_hops`.
- **R3 — topics.** `GET /v1/graph/topics` lists the topics the graph actually holds, with entity counts, so the operator
  can see what "analysis by subject" would even mean today.
- **R4 — CLI.** `amem graph node|neighbours|path|topics`, same four surfaces, `--json`/`--jsonl` for machines (the
  `demo-repo` rule: a command without a machine shape is not finished).
- **R5 — the walk-through.** A recorded transcript on the **real store**: name an entity, read its neighbourhood, walk one
  hop to an item, and show the item's text. The operator must be able to repeat it with the commands printed. **If he
  cannot walk it himself, the spec is not done** — the endpoints answering 200 is not the acceptance.
- **R6 — bounded work.** Every traversal carries a hard cap (nodes visited, hops, wall-clock ms) and reports when the cap
  was hit. A traversal that can run unbounded on a 40 k-edge graph is an outage waiting for a query.

## Exit criteria

- [ ] `cargo test -p agent-memory-server --test graph_navigation` — four route tests plus the near-misses: a node with no edges (200, empty), a missing node (404), no path within `max_hops` (200, `found:false`), and a cap that is actually hit (reported, not swallowed).
- [ ] `AMEM_URL=… cargo xtask canary` extended: the topics surface is non-empty **on the live store** — a 200 with `[]` is RED, as it is for `graph-context` today.
- [ ] The recorded walk-through exists as a file under `docs/ops/`, with the exact commands and their output.
- [ ] `cargo clippy --all-targets -- -D warnings` and `cargo fmt --all --check`
- [ ] `/v1/health` gains nothing it cannot measure: if a navigation surface is added, the phase that gates it is derived, not declared.

## Guardrails

- **Do not add a traversal without a cap** (R6). The graph is 11 524 edges today and grows with the corpus.
- **Do not reuse `graph-context` for navigation.** It is the injection surface: one list, no edges, called on every
  `pre_llm_call`. Changing its shape would change what every prompt receives.
- **Do not invent an identity scheme**: the node name is the entity label the store already uses. If a qualified path is
  ever needed (as it is for code), it must be **added** alongside, never substituted — 40 days of `graph_chars=0` is the
  precedent for what a silent identity mismatch costs.
- **Do not park spec-26 again to pay for this.** Multi-hop is R1's `depth` parameter; it is the same mechanism, not a
  separate feature.
