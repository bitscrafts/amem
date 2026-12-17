# amem — spec-33: indexing a codebase into amem
#: depends=31-a-graph-you-can-walk status=ready block=-

- **Project**: `/projects/amem`
- **Priority**: the operator, verbatim: *«outra coisa importante para ser registada é a indexação de codebases! …
  graphify, e outros, isso poderia ser uma feature do amem!»* and the standing decision of 2026-12-02 — the code
  graph is stored **in amem** as items + typed relations so that ANY session (an demo-repo worker, a Hermes session, a
  Claude session) asks *"what does this change touch?"* through amem's own graph tools, with `node` and `trail`
  uninstalled.
- **Source**: NEED-006 in `docs/ops/QUEUE-MASTER.md`; the prior art that settles three decisions is
  `docs/01-research/2026-12-13-codebase-indexing-prior-art.md`; the behavioural reference is `demo-repo graph
  build|grep|skeleton|callers|blast`, proven working on this tree (its counts are the reconciliation target).

## What exists today, measured

- amem has an **entity graph** built from its corpus: `ENTITY` (name, entity_type, description, items,
  item_degree, relation_degree) and `RELATION` (source, target, description, strength, items), with
  `ENTITY_BY_ITEM` / `RELATION_BY_ENTITY` multimaps. `EntityRecord`/`RelationRecord` live in
  `crates/core/src/entity_graph.rs`.
- **`RelationRecord` has no type**: only `description`, `strength`, `items`. A typed edge (`calls`, `contains`,
  `imports`, `case_of`) has nowhere to go today.
- There is **no** codebase indexing capability at all: no parser, no `amem index` verb, no per-file state.
- The bar, measured 2026-12-13 on `demo-repo`: `demo-repo graph build` → `{"defs":4052,"edges":11524,"files":575,
  "ms":1022,"reparsed":0,"reused":575}`; graphify on the same tree: 4 s → 7 781 nodes / 16 487 edges.

## Requirements

1. **`amem index <path>`** — a subcommand of the deployed binary, in Rust, with **no node or python runtime**, no
   new service. It prints one JSON object (`--json`) with `files`, `defs`, `edges`, `ms`, `parsed`, `reused`,
   `reparsed`, and `source` (`worktree`), and a tab-separated summary otherwise.
2. **Node identity is `repo:path::symbol_path`** (`repo` = the directory name, `symbol_path` = the qualified path
   inside the file). Never a line number, never a content hash: an edit moves lines and hashes and must not orphan
   the edges that point at a symbol. Line and hash are **attributes**.
3. **One item per file, typed relations between entities.** For each indexed file: an item keyed
   `code/<repo>/<path>` (content = the file's skeleton, so search and the embedding leg can find a file by what it
   declares); entities `CODE_FILE` (name `repo:path`) and `CODE_SYMBOL` (name `repo:path::symbol_path`); relations
   `contains` (file → symbol, symbol → nested symbol), `calls` (symbol → symbol), `imports` (file → file), `case_of`
   (variant → enum). Every one of them cites the file's item key in `items`, so the file **owns** its facts.
4. **Typed relations are a first-class field.** `RelationRecord` gains `kind` (`contains` / `calls` / `imports` /
   `case_of` / `related`), defaulting to `related` so every existing row and every LLM-extracted edge keeps
   working unchanged. The edge id includes the kind, so one pair may carry `calls` and `imports` without one
   collapsing into the other.
5. **Incremental by file.** A per-file record (path → content hash) is kept in the store. Re-indexing parses only
   files whose hash changed and prints `reparsed`; unchanged files are `reused`. When a file changes, **its**
   entities and relations (those citing its item key) are removed and re-added; another file's entities and its
   inbound edges survive. A deleted file's nodes and owned edges disappear and nothing dangles.
6. **A question answered from amem alone.** For a real diff (`git diff --name-only <base>..HEAD`), amem answers
   *"what does this change touch?"* from the store (the changed files' symbols, their callers, and the files those
   callers live in) **with graphify and node uninstalled**. This is the acceptance that makes it a feature rather
   than a dump.
7. **Bar**: indexing `demo-repo` (575 files) costs **≤ 2× 1 022 ms**, `reparsed` is printed and is **0** on a warm
   tree, and the counts are **reconciled against demo-repo's `defs 4052 / edges 11524` on the same tree the same day**
   (a difference is reported as a named delta, not rounded away).

## Design decisions this spec takes (from the prior art)

- **D1 identity**: qualified path, stable across edits (SCIP; and demo-repo already does it) — requirement 2.
- **D2 ownership**: a file owns the facts it declares; re-indexing it replaces exactly those — requirement 5.
- **D3 materialise or resolve at query time**: **materialise** nodes and edges in the store, because the operator's
  requirement is that any session answers through amem's own graph tools (`graph`, `search`, the MCP surface)
  without a parser at hand; parity with demo-repo's counts is the check that materialising lost nothing.

## Exit criteria

- `amem index <path> --json` on a checkout prints `files`, `defs`, `edges`, `ms`, `parsed`, `reused`, `reparsed`,
  `source`, and exits 0.
- A second run on the same tree prints `reparsed: 0` and `reused: <files>`.
- Touching one file and re-indexing prints `reparsed: 1`; a call from an untouched file to an edited symbol still
  resolves (inbound edges survive).
- Deleting a file removes its `CODE_FILE` / `CODE_SYMBOL` entities and every relation that cites its item key, and
  leaves no relation pointing at a missing entity.
- `SELECT`/dump over the store shows relations with `kind` in {`contains`,`calls`,`imports`,`case_of`} for the
  indexed repo, and existing `related` edges still present.
- One command answers "what does this change touch?" for a real diff from amem alone (graphify and node removed
  from PATH for the test).
- Counts reconciled against `demo-repo graph build --json` on the same tree, with any delta named.

## Guardrails

- Do **not** add node, python, tree-sitter or any external parser service: the extractor is Rust (`syn` is already
  the reference choice in `demo-repo-graph`). No network at index time.
- Do **not** put line numbers or content hashes in node identity, and do not let a re-index of one file rewrite
  another file's facts.
- Do **not** break the corpus graph: `kind` defaults to `related`, existing edges and the LLM extraction path are
  untouched.
- Index the **working tree**, not `git show HEAD:` — an agent reads files on disk.
- `cargo xtask gate` must be green before any commit; no commit while it is red.
