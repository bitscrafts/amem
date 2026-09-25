#!/usr/bin/env python3
"""spec-09 R1 criterion: df must count ITEMS, not occurrences.

Exits 0 only when the fix is present AND the pairing path is untouched.

Three-way verified (spec-author skill):
  (1) FAILS on the pre-implementation tree
  (2) PASSES on a correct implementation
  (3) FAILS on the specific wrong shape: deduplicating `concept_sequence` itself
      instead of only the df accumulation (which would change every edge weight
      and break `a_rebuilt_graph_equals_an_incrementally_built_one`)

Written in Python, not shell: the shell version was tried first and reported FAIL
on a *correct* implementation, because the naive `grep ... | while read` form and
the multi-site check interacted badly. A criterion that false-fails is worse than
no criterion -- it sends the implementer to fix working code.
"""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
GRAPH = ROOT / "crates/core/src/graph.rs"
LANE = ROOT / "crates/core/src/graph_lane.rs"
TESTS = ROOT / "crates/core/tests/integration_graph_lane.rs"


def fail(msg: str) -> "None":
    print(f"FAIL: {msg}")
    sys.exit(1)


for p in (GRAPH, LANE, TESTS):
    if not p.exists():
        fail(f"missing file: {p}")

graph = GRAPH.read_text()
lane = LANE.read_text()
tests = TESTS.read_text()

# --- 1. the acceptance test exists, by name -------------------------------------
if "fn df_counts_items_not_occurrences" not in (lane + tests):
    fail("df_counts_items_not_occurrences not found in graph_lane.rs or the lane test file")

# --- 2. NO df accumulation may iterate the raw `sequence` -----------------------
# The defect is `for concept in &sequence { ... df ... }`. There are TWO such
# sites (index_item ~:310 and remove_item ~:349); BOTH must be fixed, so this
# checks every occurrence within a few lines of `inner.df`.
bad_sites = []
for m in re.finditer(r"for concept in &sequence\s*\{", graph):
    window = graph[m.start(): m.start() + 400]
    if "df" in window:
        line_no = graph[: m.start()].count("\n") + 1
        bad_sites.append(line_no)
if bad_sites:
    fail(
        "df still accumulates over the undeduplicated `sequence` at line(s) "
        + ", ".join(str(x) for x in bad_sites)
        + " -- both the index and the remove site must dedup"
    )

# --- 3. the dedup must be applied to df ONLY, not to the pairing input ----------
# `window_pairs(&sequence)` must still receive the full position-ordered
# sequence, and `concept_sequence` must still emit every token position and every
# bigram. If the sequence itself was deduplicated, edge weights change.
if "window_pairs(&sequence)" not in graph:
    fail("window_pairs no longer receives the full `sequence` -- the pairing path was changed")
if "sequence.push(token.clone())" not in graph:
    fail("concept_sequence no longer pushes every token position -- the pairing path was changed")
if 'sequence.push(format!("{token}_{next}"))' not in graph:
    fail("concept_sequence no longer pushes bigrams -- the pairing path was changed")

# --- 4. the doc comment's claim must be true, or replaced with a reason ----------
CLAIM = "each distinct concept in this item counts once"
if CLAIM not in graph and "dedup" not in graph.lower():
    fail("the df comment was removed without replacement; the reason it existed is now lost")

print("OK: R1 satisfied -- df counts items, pairing path untouched")
sys.exit(0)
