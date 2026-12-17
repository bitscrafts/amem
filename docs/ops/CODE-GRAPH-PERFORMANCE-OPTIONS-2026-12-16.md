# Making the amem code graph faster — the four-layer recipe against what amem measures

> **Status: reference (dated record).** Kept for provenance; it describes the state at its own date, not the current system — see `docs/INDEX.md` for the catalogue and `HANDOFF.md` for current state.

**Date**: 2026-12-16. **Question** (operator, verbatim): «analise e documente a analise abaixo, veja se ha alguma
maneira de fazer o amem performar melhor!» — with a one-page recipe for a single-file Rust code-graph binary:
`ignore` + `gix-index` + `blake3` for discovery, `tree-sitter` (+ `stack-graphs`, `ast-grep-core`) for
extraction, `petgraph` StableGraph + `redb` for storage/traversal, `tantivy` + `fst`/`nucleo-matcher` +
`grep-searcher` for search, a `SymbolId` from (path, kind, qualified name, signature hash), and a two-phase
(parallel define, then cross-file resolve) pass.

This document maps the recipe onto what amem actually does today, quotes what was measured, and ranks what is
worth taking. Every number below was measured on this machine (32 cores, shared target dir) on demo-repo
(316 `.rs` files, 3 918 defs, 11 685 edges) against amem's own code index, unless stated.

## 1. What amem already is, layer by layer

| recipe layer | recipe's crate | amem today | verdict |
|---|---|---|---|
| discovery | `ignore`, `gix-index`, `blake3`/`xxhash` | custom `std::fs::read_dir` walk (skips dot names and a `SKIP_DIRS` list, `.rs` only) + **sha256** of every file per run (`codeidx::walk_rust`, `codeidx::sha256_hex`) | partial: no `.gitignore` awareness, no mtime/index fast path, sha256 slower than blake3 — see §3 C/D/E |
| extraction | `tree-sitter` + grammars, `stack-graphs`, `ast-grep-core` | `syn` full Rust AST in `amem-codeidx` (`parse_rust`): symbols, calls (free + method, with `method: bool`), imports, `case_of`, byte ranges; **one pass per changed file, sequential** (before this round) | adequate; parallelised in this round (§2 A). tree-sitter-stack-graphs is the only route to a better resolution than name+scope matching (§3 F) |
| storage | `redb` | `redb` — same choice: `ENTITY`, `RELATION`, `ENTITY_BY_ITEM`, `RELATION_BY_ENTITY`, `CODE_FILES`; delta write per file (`replace_code_graph`/`apply_code_graph_delta`) | already what the recipe asks for; no SQLite needed |
| traversal | `petgraph::StableGraph` | immutable in-memory snapshot + adjacency map built once per reload (`entity_snapshot.rs`, `graph_retrieval::build_adjacency`), BFS in the nav/graph-lane code | equivalent for the measured work; petgraph brings BFS/DFS/pagerank helpers, not a missing capability (§3 H) |
| search | `tantivy`, `fst`/`nucleo-matcher`, `grep-searcher` | `tantivy` BM25 over **items**; **code symbols are not in any text index** (F7 says code makes no item); no prefix autocomplete; no grep fallback | the real gap: symbols are addressable only by `graph/node/<name>`, never by text search (§3 J) |
| identity | `SymbolId = hash(path, kind, qualified_name, signature_hash)` | human name key `repo:path::qualified_path` (`graph_key`, case-sensitive since F11); the whole repo's facts are re-resolved on every apply | no gap for today's resolution model; a signature hash would add invalidation precision only if resolution became incremental per file (§3 I) |
| two-phase | parallel defs (rayon), cross-file resolve over the dirty subset | **pass 1 = client-side parse of changed files** (now parallel, §2 A); pass 2 = whole-repo resolve on the server (`build_graph`), then delta write | pass 2 is whole-repo by design (it is what makes an incremental index equal a full one); measured at ~300 ms for 316 files |

## 2. What was changed this round (measured before → after)

| change | measurement | before | after |
|---|---|---|---|
| **A. parallel parse** of the changed files (`rayon::par_iter` in `code_index::index_repo` and `collect_updates`) | `parse_ms` of a cold local index of demo-repo (read+hash+syn) | 354 ms (of which read+hash 51, syn 303) | **66 ms** |
| **B. skip the post-apply work when nothing changed** (`memory::code_index_apply` returned early on `skipped_write`; before: 2 snapshot reloads of ~13k entities + `mentions_for` + `replace_mentions` even on a no-op) | `POST /v1/code/demo-repo/facts` with empty updates | 455–506 ms on the live graph | **116–151 ms live** (166–191 ms on the local copy); warm `amem index --base-url` wall 612 → **162–173 ms** |
| (earlier today) **HNSW graph cache** | boot to semantic-ready, live store 40k vectors | 5.08 s rebuild | **0.89 s** restore+dump (live: restored at 02:12:57Z) |

## 3. What from the recipe is worth taking, ranked

**C. `ignore` crate for the walk** — amem's walker only knows its own `SKIP_DIRS`; a repo with vendored `.rs`
files not in that list (e.g. `vendor/`, `third_party/`) gets indexed, and `.gitignore` is not honoured. Gain is
correctness more than speed (walk is inside the 51 ms read+hash). Effort: one dependency, one function.
**Settle it**: index a repo with a `vendor/x.rs` ignored by `.gitignore` — today it is indexed.

**D. mtime+size (or `gix-index`) before hashing** — the warm run still reads and sha256s ALL 316 files: 51 ms of
a 140 ms local warm index; for a 5 000-file repo that is ~0.8 s per run. A (mtime, size, inode) table in
`CODE_FILES` (or the git index via `gix`) skips the read when unchanged; a hash is still computed when mtime
lies. **Settle it**: on a 5 000-file tree, measure warm run before/after; expect 140 ms → ~15 ms at 316 files.

**E. blake3 instead of sha256** — hashing is ~51 ms/316 files including the read; blake3 is ~2–3× the speed of
sha256 on this data, so the saving is ~15–20 ms per cold run. Not worth a state-format change (every stored
state would be invalid) until D is done.

**F. `tree-sitter` + `stack-graphs` for resolution** — amem's callers recall against `demo-repo graph callers` is
**0.934** on the 27-symbol sample (57/61) after the F9-next fix, extras 0; the remaining misses are ambiguity
that name+scope tiers cannot see (`x.foo()` where `foo` is defined on several types, calls inside closures).
Stack graphs resolve references by scope from the grammar. This is the only way past ~0.95 recall; it is a
large change (new grammar deps, new extractor alongside `syn`, byte-range mapping). Do it only if 0.95 is not
enough.

**G. `ast-grep-core`** — not an indexing need; useful later as a query engine over the tree.

**H. `petgraph::StableGraph`** — amem already keeps the adjacency the readers use; node view is 3 ms and
graph-lane 13–20 ms live. `petgraph` becomes interesting only if we need **pagerank / impact radius** over
symbols (a new capability, not a speed fix).

**I. signature hash in the identity** — with whole-repo resolution per apply there is no stale-edge case the
hash would close; `repo:path::qualified_path` is already stable across reordering, deletion and edits that do
not rename. Not now.

**J. text search over code symbols (the real missing feature)** — today a code symbol can only be reached by
its exact node name through `/v1/graph/node/<name>`; there is no way to search "find me the symbol that
mentions `cache`". Adding a separate tantivy index (or a `code` field in the existing one) with symbol
name/docstring + `fst`/`nucleo-matcher` prefix completion would be the first search-layer work worth doing.
Keep F7 intact: this is an index of symbols, not corpus items (no `code/*` item rows). Effort: medium; the
tantivy index already exists, a second schema/doc type is mechanical.

**K. `grep-searcher` fallback** — for non-Rust files or macro-heavy code the graph cannot see. Useful but
secondary to J.

## 4. What the recipe does not answer for amem

- A **server-side** hot path the recipe has no concept of: the hook's ledger write (43.9 ms p50 / 55.2 ms p95,
  OPS-017) and the corpus graph readers (graph-context ~5 ms, graph-lane ~15 ms) dominate perceived cost, not
  the code index. Making code indexing 2× faster changes nothing for the hook.
- The recipe assumes the indexer runs where the files are. amem's deployed service runs on host where
  `/projects` does not exist: the parse happens on the workstation (client) and only facts travel (F4). That
  split is why the parallel parse (A) is the single biggest cold-path win, and why the payload is facts, not
  source.
- The recipe's "dirty subset" for tantivy: amem keeps code out of tantivy entirely (see J).

## 5. Recommended order

1. J (symbol text search) — capability, medium effort, no regression risk.
2. D + C (fast walk: mtime table or gix; `ignore` rules) — makes warm runs cheap and the walk correct.
3. B measured live (already coded; see §2) and E (blake3) only when D is not enough.
4. F (stack-graphs) only when callers recall must exceed ~0.95.
