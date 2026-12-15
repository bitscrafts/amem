# Spec: concept graph v2 — part 1 of 3 (extraction)
#: depends=- status=- block=-

**Project**: `/projects/amem`
**Part**: 1 of 3
**Shared spec**: `specs/05-concept-graph-derived-from-items.md` (the full
requirements, architecture and rationale — **read it first**)
**Depends on**: spec-05 stage 0 (`dc54241`)

This part delivers **R1, R2, R3 only** — pure functions in `graph.rs`, no
storage, no wiring. Later parts depend on this.

## Requirements

**R1 — A position-ordered sequence alongside the existing set.**

`extract_concepts(content, tags) -> Vec<String>` currently returns a
deduplicated set whose **order is non-deterministic** (`HashSet` iteration), so
no positional relation survives it. Add:

```rust
/// Position-ordered concepts: bigrams sit at the position of their FIRST
/// token, so a bigram and its constituent unigrams are adjacent. This is what
/// a sliding window needs (part 2).
pub fn concept_sequence(content: &str, tags: &[String]) -> Vec<String>
```

and keep `extract_concepts` as the **set view, derived from the sequence** (so
its order becomes first-appearance rather than `HashSet` iteration). Its
signature must not change: `conflict.rs:28` and `consolidate.rs:14` call it and
must not be edited.

**R2 — Shape filter, applied before the stoplist.**

Drop any token that is:
- entirely digits (`2026`), or
- contains three or more digits (`15t14`, `91d59f`), or
- hex-like and at least 6 chars (matches `[0-9a-f]{6,}` after lowercasing —
  catches `91d59f_turn`, `2026_16t03`).

These are the measured top hubs (`2026` had 105,132 edges = 78% of all nodes).

**R3 — Stoplist grows to a closed-class English list.**

`STOPWORDS` grows from ~54 to **≥140** entries: articles, pronouns,
prepositions, conjunctions, auxiliaries, common adverbs.

**Do NOT add domain words** (`model`, `spec`, `test`, `agent`, `user`, `path`,
`full`, `real`). Those are corpus facts; part 2's max-df rule handles them. A
hardcoded domain stoplist would hide real structure.

## TDD Contract

| Test Name | Input | Expected Output |
|---|---|---|
| `shape_filter_drops_numeric_and_hex_tokens` | `"2026 15t14 91d59f_turn scheduler"` | concepts contain `scheduler`; contain none of `2026`, `15t14`, `91d59f_turn` |
| `shape_filter_keeps_ordinary_words` | `"scheduler pooling alpha"` | all three present |
| `concept_sequence_is_position_ordered` | two calls on the same text | identical vectors, same order both times |
| `a_bigram_is_adjacent_to_its_constituents` | `"process pooling agent"` | `process_pooling` is adjacent to `process`/`pooling` in the sequence |
| `extract_concepts_equals_the_sequence_as_a_set` | `"process pooling agent"` | `extract_concepts` set == `concept_sequence` set |
| `stoplist_rejects_closed_class_words` | `"the and of that with into"` | concepts contain none of them |
| `domain_words_survive_the_stoplist` | `"model spec agent path"` | all four still present |

## Exit Criteria

```bash
# R1: both forms exist; the old contract still holds
grep -q "pub fn concept_sequence" crates/core/src/graph.rs
grep -q "pub fn extract_concepts" crates/core/src/graph.rs
cargo test --quiet --all-features -p agent-memory-core --lib graph:: 2>&1 | grep -qE "^test result: ok\. [1-9]"

# R2
cargo test --quiet --all-features -p agent-memory-core --lib shape_filter_drops_numeric_and_hex_tokens 2>&1 | grep -qE "^test result: ok\. [1-9]"
cargo test --quiet --all-features -p agent-memory-core --lib shape_filter_keeps_ordinary_words 2>&1 | grep -qE "^test result: ok\. [1-9]"

# R3: the stoplist actually grew, and domain words are NOT in it
[ "$(python3 -c "import re;s=open('crates/core/src/graph.rs').read();i=s.find('static STOPWORDS');j=s.find('];',i);print(len(re.findall(r'\"([a-z]+)\"',s[i:j])))")" -ge 140 ]
! python3 -c "import re;s=open('crates/core/src/graph.rs').read();i=s.find('static STOPWORDS');j=s.find('];',i);w=re.findall(r'\"([a-z]+)\"',s[i:j]);raise SystemExit(0 if not ({'model','spec','agent','path'} & set(w)) else 1)"

# the two existing consumers were NOT edited
git diff --quiet -- crates/core/src/conflict.rs crates/core/src/consolidate.rs

# gates
cargo test --quiet --all-features 2>&1 | grep -qE "^test result: ok"
[ "$(cargo clippy --workspace --all-targets 2>&1 | grep -cE '^warning|^error')" -le 29 ]
[ "$(cargo fmt --all -- --check 2>&1 | grep -c '^Diff in')" -le 168 ]
```

## Guardrails

- Do NOT touch storage, `load`/`save`, or `index_item` — part 3 owns those.
- Do NOT change the pairing loop — part 2 owns it.
- Do NOT add a dependency.
- Do NOT add any decay, half-life, or age-based weighting.
- Do NOT edit `conflict.rs` or `consolidate.rs`.
- Do NOT delete `concept-graph.json`.
- Keep the existing `graph.rs` tests passing.
