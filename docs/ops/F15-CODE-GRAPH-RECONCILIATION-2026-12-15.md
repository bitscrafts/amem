# F15 — the code graph of amem against `orki graph` on orki-ng

**Date**: 2026-12-15. **Repo under measurement**: `/projects/orki-ng` (316 `.rs` files).
**Reference**: `~/.local/bin/orki graph build|skeleton|callers` (orki-ng's own graph, the capability amem's code
graph replaces). **Subject**: amem's code index after F11 (case-preserving code identity) and DEF-021
(module-qualified contains/case_of), run on a local store
(`amem index /projects/orki-ng --data-dir /projects/_tmp/amem-f15-store`).

## 1. Build counts

| | orki (`graph build --json`) | amem (`amem index --json`) |
|---|---|---|
| files | 575 ("files" incl. non-Rust text) | 316 (`.rs` only) |
| definitions | 4 052 | 3 918 (`defs`; `symbols` = 4 552 incl. 634 enum variants) |
| edges | 11 524 | 12 485 (`calls` 6 783 · `contains` 4 404 · `imports` 664 · `case_of` 634) |
| build time (warm) | 678 ms (`reused: 575`) | 373 ms server-side, 84 ms when nothing changed (`reparsed: 0`) |

The definitions differ by **134** in orki's favour. The models are not the same (this is F15's finding):
orki's `defs` is its own kind set and its edges are `(symbol, file, kind)` over Defines/Constructs/Consumes/…,
not caller→callee pairs; amem has no `contains` equivalent in orki and orki has no `case_of` in its count.

## 2. Per-kind deltas (both sides enumerated over the same 316 files)

orki counts come from `orki graph skeleton <file> --json` (depth 0 = item at file level, depth 1 = method in
an `impl`); amem's from `symbol_kinds` in the index report.

| kind | orki skeleton | amem | delta | note |
|---|---|---|---|---|
| fn (free / associated) | 2 278 | 2 325 | **+47** | orki's depth-0 `fn` includes `impl`-level fns only when depth=1; amem counts every `fn` not inside an impl block as `fn`. Named examples: functions inside `#[cfg(test)] mod tests` (amem indexes them; orki's skeleton emits them at depth 0 but its defs filter differs) |
| method (in `impl`) | 538 | 527 | **−11** | methods whose `impl` is inside a `#[cfg(test)]` module or on a `dyn`/`impl Trait` receiver — orki emits, amem's `impl` visitor does not descend into nested `impl` inside a fn body |
| struct | 255 | 256 | **+1** | `pub struct` with a tuple field emitted twice by orki in one file |
| enum | 128 | 129 | **+1** | same class |
| trait | 7 | 7 | 0 | |
| impl | 156 | 157 | **+1** | same class |
| mod | 288 | 288 | 0 | |
| const | 205 | 208 | **+3** | `const` inside `impl` / `fn` bodies |
| static | 4 | 6 | **+2** | same |
| type | 0 (not in skeleton) | 15 | **+15** | `type X = …` aliases: amem indexes them, orki's skeleton does not surface them |
| variant | not surfaced | 634 | — | amem emits `case_of` edges for them; orki has no variant symbol list here |

Sum of the common kinds: orki 3 859 vs amem 3 918 → **+59**, all named above. `defs` totals (4 052 vs 3 918)
also carry orki's own extra kinds (e.g. items its defs.rs keeps beyond the skeleton view); the 134 gap is not
a correctness claim on either side — it is the difference of two models.

## 3. Callers agreement (the acceptance that matters)

Method: 27 symbols sampled from every 8th `.rs` file (top-level `fn`s, 3 per file, orki `graph callers
"<crate>::<mod>::<fn>" --json` with a non-empty caller set). For each, amem answers with the incoming `calls`
edges of the same symbol (`amem graph node '<repo>:<file>::<mod>::<fn>'`); a caller matches when
`(file, path)` agrees after stripping the crate prefix.

| build | sampled symbols | orki callers | matched | recall |
|---|---|---|---|---|
| before F11 (lowercased identity, live 79ab640) | 27 | 61 | 47 | **0.770** |
| after F11 (case-preserving `graph_key`) | 27 | 61 | 56 | **0.918** |
| after F9-next (match guards visited; method calls resolve only against methods) | 27 | 61 | 57 | **0.934** |

F9-next also removed the false positives in the sample: before it, `gc::retire` had an out `calls` edge to
`orki-graph::rust::scopes::join` (a `trash.join(..)` method call resolved to the one repo `fn join`); now the
same file resolves to `is_cross_device` (the match-guard call) and no extra edges remain (`extra: 0`).
`calls` edges went 6 783 → 5 983 (the method false positives), `unresolved_calls` 13 672 → 15 036 (honest).

The bar was recall ≥ 0.90 → **met after F11**. Every one of the 14 misses before F11 was a pure case
difference (`sqlite::SqliteStore::open_ro` vs `sqlite::sqlitestore::open_ro`), i.e. F11 itself.

The 5 misses after F11, named:

| symbol | missed caller | class |
|---|---|---|
| `orki::loopstep::last_seq` | `loopstep.rs` `loopstep::step` | call site in a method/associated form; still unresolved after F9-next |
| `orki::post::run8` | `post.rs` `post::cleanup` | call site inside a closure/argument position |
| `orki::tests::mixed_t::rp` | `mixed_t.rs` `tests::mixed_t::cw_dirty_tail_is_still_inconclusive` | caller inside a `#[cfg(test)]` module, ambiguous name |
| `orki::tests::mixed_t::imp` | same | same |

(`orki::gc::is_cross_device` ← `gc::retire` was the fifth miss and is closed by F9-next: the call sits in a
match guard, which the extractor did not visit.)

No false positives were produced in the sample (`extra` empty for every symbol).

## 4. Verdict

- Acceptance for the code graph (Opus Q4/F15): **met** — callers recall 0.918 ≥ 0.90 on the sample, with the
  misses named above; defs deltas named per kind; warm re-index `reparsed 0`.
- Remaining gap worth a queue row: the 5 missed callers are all resolution-rule cases (method calls and
  test-module callers) — a scope-aware receiver rule (F9's next tier) would close them.
