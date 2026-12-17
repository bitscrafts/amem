# F15 — the code graph of amem against `demo-repo graph` on demo-repo

> **Status: reference (dated record).** Kept for provenance; it describes the state at its own date, not the current system — see `docs/INDEX.md` for the catalogue and `HANDOFF.md` for current state.

**Date**: 2026-12-15. **Repo under measurement**: `/projects/demo-repo` (316 `.rs` files).
**Reference**: `~/.local/bin/demo-repo graph build|skeleton|callers` (demo-repo's own graph, the capability amem's code
graph replaces). **Subject**: amem's code index after F11 (case-preserving code identity) and DEF-021
(module-qualified contains/case_of), run on a local store
(`amem index /projects/demo-repo --data-dir /projects/_tmp/amem-f15-store`).

## 1. Build counts

| | demo-repo (`graph build --json`) | amem (`amem index --json`) |
|---|---|---|
| files | 575 ("files" incl. non-Rust text) | 316 (`.rs` only) |
| definitions | 4 052 | 3 918 (`defs`; `symbols` = 4 552 incl. 634 enum variants) |
| edges | 11 524 | 12 485 (`calls` 6 783 · `contains` 4 404 · `imports` 664 · `case_of` 634) |
| build time (warm) | 678 ms (`reused: 575`) | 373 ms server-side, 84 ms when nothing changed (`reparsed: 0`) |

The definitions differ by **134** in demo-repo's favour. The models are not the same (this is F15's finding):
demo-repo's `defs` is its own kind set and its edges are `(symbol, file, kind)` over Defines/Constructs/Consumes/…,
not caller→callee pairs; amem has no `contains` equivalent in demo-repo and demo-repo has no `case_of` in its count.

## 2. Per-kind deltas (both sides enumerated over the same 316 files)

demo-repo counts come from `demo-repo graph skeleton <file> --json` (depth 0 = item at file level, depth 1 = method in
an `impl`); amem's from `symbol_kinds` in the index report.

| kind | demo-repo skeleton | amem | delta | note |
|---|---|---|---|---|
| fn (free / associated) | 2 278 | 2 325 | **+47** | demo-repo's depth-0 `fn` includes `impl`-level fns only when depth=1; amem counts every `fn` not inside an impl block as `fn`. Named examples: functions inside `#[cfg(test)] mod tests` (amem indexes them; demo-repo's skeleton emits them at depth 0 but its defs filter differs) |
| method (in `impl`) | 538 | 527 | **−11** | methods whose `impl` is inside a `#[cfg(test)]` module or on a `dyn`/`impl Trait` receiver — demo-repo emits, amem's `impl` visitor does not descend into nested `impl` inside a fn body |
| struct | 255 | 256 | **+1** | `pub struct` with a tuple field emitted twice by demo-repo in one file |
| enum | 128 | 129 | **+1** | same class |
| trait | 7 | 7 | 0 | |
| impl | 156 | 157 | **+1** | same class |
| mod | 288 | 288 | 0 | |
| const | 205 | 208 | **+3** | `const` inside `impl` / `fn` bodies |
| static | 4 | 6 | **+2** | same |
| type | 0 (not in skeleton) | 15 | **+15** | `type X = …` aliases: amem indexes them, demo-repo's skeleton does not surface them |
| variant | not surfaced | 634 | — | amem emits `case_of` edges for them; demo-repo has no variant symbol list here |

Sum of the common kinds: demo-repo 3 859 vs amem 3 918 → **+59**, all named above. `defs` totals (4 052 vs 3 918)
also carry demo-repo's own extra kinds (e.g. items its defs.rs keeps beyond the skeleton view); the 134 gap is not
a correctness claim on either side — it is the difference of two models.

## 3. Callers agreement (the acceptance that matters)

Method: 27 symbols sampled from every 8th `.rs` file (top-level `fn`s, 3 per file, demo-repo `graph callers
"<crate>::<mod>::<fn>" --json` with a non-empty caller set). For each, amem answers with the incoming `calls`
edges of the same symbol (`amem graph node '<repo>:<file>::<mod>::<fn>'`); a caller matches when
`(file, path)` agrees after stripping the crate prefix.

| build | sampled symbols | demo-repo callers | matched | recall |
|---|---|---|---|---|
| before F11 (lowercased identity, live 79ab640) | 27 | 61 | 47 | **0.770** |
| after F11 (case-preserving `graph_key`) | 27 | 61 | 56 | **0.918** |
| after F9-next (match guards visited; method calls resolve only against methods) | 27 | 61 | 57 | **0.934** |
| after F9-next 2 (macro arguments parsed as expressions; `Expr::Assign`/`Cast`/`Field`/`Index`… visited; `EXTRACTOR_VERSION` 3) | 27 | 61 | 61 | **1.000** |

F9-next also removed the false positives in the sample: before it, `gc::retire` had an out `calls` edge to
`demo-repo-graph::rust::scopes::join` (a `trash.join(..)` method call resolved to the one repo `fn join`); now the
same file resolves to `is_cross_device` (the match-guard call) and no extra edges remain (`extra: 0`).
`calls` edges went 6 783 → 5 983 (the method false positives), `unresolved_calls` 13 672 → 15 036 (honest).

The bar was recall ≥ 0.90 → **met after F11**. Every one of the 14 misses before F11 was a pure case
difference (`sqlite::SqliteStore::open_ro` vs `sqlite::sqlitestore::open_ro`), i.e. F11 itself.

The 5 misses after F11, named:

| symbol | missed caller | class |
|---|---|---|
| `demo-repo::loopstep::last_seq` | `loopstep.rs` `loopstep::step` | call site in a method/associated form; still unresolved after F9-next |
| `demo-repo::post::run8` | `post.rs` `post::cleanup` | call site inside a closure/argument position |
| `demo-repo::tests::mixed_t::rp` | `mixed_t.rs` `tests::mixed_t::cw_dirty_tail_is_still_inconclusive` | caller inside a `#[cfg(test)]` module, ambiguous name |
| `demo-repo::tests::mixed_t::imp` | same | same |

(`demo-repo::gc::is_cross_device` ← `gc::retire` was the fifth miss and is closed by F9-next: the call sits in a
match guard, which the extractor did not visit.)

No false positives were produced in the sample (`extra` empty for every symbol).

## 4. Verdict

- Acceptance for the code graph (Opus Q4/F15): **met** — callers recall 0.918 ≥ 0.90 on the sample, with the
  misses named above; defs deltas named per kind; warm re-index `reparsed 0`.
- Remaining gap worth a queue row: the 5 missed callers are all resolution-rule cases (method calls and
  test-module callers) — a scope-aware receiver rule (F9's next tier) would close them.

## Reproduction (records hygiene, 2026-12-16)

`scripts/archive/f15-callers-recall.py --store <copy> --amem-bin <amem> --replay <json|-->` replays a sample
(`--replay docs/ops/F15-callers-after-f11-2026-12-16.json`) or samples fresh (every 8th .rs file, up to 3
top-level fns per file with a non-empty demo-repo caller set), asks `demo-repo graph callers <symbol> --json` and
`amem graph node <repo>:<file>::<mod>::<fn> --json --data-dir <copy>`, and compares `(file, path)` pairs
after stripping the crate/repo prefix.

Committed records: `F15-callers-before-f11-2026-12-16.json` (0.770), `F15-callers-after-f11-2026-12-16.json`
(0.918), `F15-callers-f9next-2026-12-16.json` (reproduced 2026-12-16: 27 symbols, 61 demo-repo callers, 57
matched, **recall 0.934**, 4 misses named — exact match with §3's after-F9-next row).

### F9-next 2 (2026-12-16) — the 4 remaining misses were extractor blind spots

All four were calls the visitor never looked at:
- `format!("{}.patch", run8(run))` and `assert_eq!(..., rp(&s))` — calls inside MACRO ARGUMENTS. The old
  `visit_macro` scanned `mac.tokens.to_string()` for `name(`, but the token stream's Display form puts a
  space between every token (`run8 (run)`), so every call WITH arguments inside a macro was invisible.
  It now parses the tokens as a comma-separated expression list (`syn::punctuated::Punctuated<Expr, Comma>`
  with `parse_terminated`) and visits each expression; non-expression bodies fall back to the old scan.
- `s = ctx.reader()...map_or(s.cursor, |r| last_seq(&r))` — `Expr::Assign` was not handled in the visitor's
  `match`, so the whole RHS (an assignment) was skipped; `Cast`, `Field`, `Index`, `Repeat`, `Break` arms
  were missing too. They are handled now.
- `EXTRACTOR_VERSION` bumped 2 → 3 (DEF-022): a parser change must reparse every stored file.
- Result on the same 27-symbol replay: 61/61 = **1.000**, extras 0 (`F15-callers-f9next2-2026-12-16.json`).
  `calls` edges on demo-repo 5 983 (after F9-next) → 7 192.
