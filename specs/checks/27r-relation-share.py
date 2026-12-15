#!/usr/bin/env python3
"""spec-27 R8: the relation-carrying share, by the SAME method plus a replay.

Three modes:

--log
    Reproduce the baseline by the method the certification doc used: parse
    `~/.hermes/state/amem-access.log` (READ-ONLY), take the last 80 firings
    dated before 2026-09-29, and classify each by its `graph=<e>e/<r>r`
    field. Exits 0 iff it reproduces no-graph 8 / zero-relation 37 /
    >=1 relation 35. This proves the counting rule.

--replay
    Write those 80 logged `q=` values to
    /projects/_tmp/relation-share/queries.jsonl together with the frozen
    off-topic control list, run `entity_grade <store copy> <queries> 0
    --relation-share <out.tsv>` on a fresh `mktemp -d` copy of
    /projects/_tmp/c48-corpus, and print both shares raw. Exits 0 iff
    new_rels > 0 for at least 56/80 logged queries AND for at most 1/10
    off-topic queries.

--after-deploy <ISO-ts>
    Apply the --log counting rule to the first 80 firings at or after
    <ISO-ts>. Exits 0 iff >= 60% carry >=1 relation. Needs the deploy step
    and a flipped default (spec-27 R10); it is the orchestrator's, not the
    implementer's.

Never computes a share over a partial set: a missing log, a window of fewer
than 80 firings, or a replay row count != 90 exits non-zero.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import tempfile

LOG = os.path.expanduser("~/.hermes/state/amem-access.log")
WINDOW = 80
CUTOFF = "2026-09-29"
EXPECT = {"no_graph": 8, "zero_relations": 37, "with_relations": 35}

CORPUS_SRC = "/projects/_tmp/c48-corpus"
OUT_DIR = "/projects/_tmp/relation-share"
QUERIES = os.path.join(OUT_DIR, "queries.jsonl")
REPLAY_TSV = os.path.join(OUT_DIR, "replay.tsv")

MIN_LOGGED_NEW = 56  # >= 70% of 80
MAX_OFFTOPIC_NEW = 1  # of 10

# Frozen, verbatim (spec-27 R8).
OFF_TOPIC = [
    "recipe for banana bread with walnuts",
    "what is the weather in lisbon tomorrow",
    "translate good morning into japanese",
    "best hiking trails in patagonia",
    "how many moons does jupiter have",
    "write a haiku about autumn leaves",
    "convert 30 celsius to fahrenheit",
    "who won the 1998 football world cup",
    "explain photosynthesis to a child",
    "suggest a name for a golden retriever puppy",
]

LINE = re.compile(r'^(\d{4}-\d\d-\d\dT[\d:]+Z)\s+.*?graph=(\d+)e/(\d+)r\s.*?q="(.*)"\s*$')


def read_firings() -> list[tuple[str, int, int, str]]:
    if not os.path.isfile(LOG):
        print(f"FAIL: access log not found: {LOG}", file=sys.stderr)
        sys.exit(2)
    out = []
    with open(LOG, encoding="utf-8", errors="replace") as f:
        for line in f:
            m = LINE.match(line.rstrip("\n"))
            if m:
                out.append((m.group(1), int(m.group(2)), int(m.group(3)), m.group(4)))
    return out


def classify(window: list[tuple[str, int, int, str]]) -> dict[str, int]:
    return {
        "no_graph": sum(1 for _, e, r, _ in window if e == 0 and r == 0),
        "zero_relations": sum(1 for _, e, r, _ in window if e > 0 and r == 0),
        "with_relations": sum(1 for _, _, r, _ in window if r > 0),
    }


def baseline_window() -> list[tuple[str, int, int, str]]:
    firings = [f for f in read_firings() if f[0] < CUTOFF]
    if len(firings) < WINDOW:
        print(f"FAIL: only {len(firings)} firings before {CUTOFF}, need {WINDOW}", file=sys.stderr)
        sys.exit(2)
    return firings[-WINDOW:]


def mode_log() -> int:
    window = baseline_window()
    got = classify(window)
    print(f"window: {len(window)} firings, first {window[0][0]}, last {window[-1][0]}")
    print(f"no graph block (0e)         : {got['no_graph']}")
    print(f"entities but zero relations : {got['zero_relations']}")
    print(f">=1 relation                : {got['with_relations']}")
    print(f"share carrying >=1 relation : {100 * got['with_relations'] / WINDOW:.1f}%")
    print(f"expected                    : {EXPECT}")
    if got == EXPECT:
        print("OK: the counting rule reproduces the recorded baseline")
        return 0
    print("FAIL: the counting rule does NOT reproduce 8 / 37 / 35", file=sys.stderr)
    return 1


def build_binary() -> str:
    env = dict(os.environ, PATH="/usr/local/cargo/bin:" + os.environ.get("PATH", ""))
    repo = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
    rc = subprocess.run(
        ["cargo", "build", "-p", "agent-memory-core", "--example", "entity_grade",
         "--features", "entity-graph,llm"],
        cwd=repo, env=env,
    ).returncode
    if rc != 0:
        print("FAIL: cargo build entity_grade", file=sys.stderr)
        sys.exit(2)
    binary = os.path.join(repo, "target", "debug", "examples", "entity_grade")
    if not os.access(binary, os.X_OK):
        print(f"FAIL: binary not found at {binary}", file=sys.stderr)
        sys.exit(2)
    return binary


def load_replay(path: str) -> list[tuple[str, int, int, str]]:
    """Rows of `entity_grade --relation-share`: (group, baseline_rels, new_rels, query)."""
    rows = []
    with open(path, encoding="utf-8") as f:
        for line in f:
            _idx, group, base, new, q = line.rstrip("\n").split("\t", 4)
            rows.append((group, int(base), int(new), q))
    return rows


def replay_summary(path: str = REPLAY_TSV) -> dict:
    """The replay's shares and its pass/fail, from an existing per-query TSV.
    Shared with 27r-default-relations.py so the R10 clause applies THIS rule."""
    rows = load_replay(path)
    logged = [r for r in rows if r[0] == "log"]
    off = [r for r in rows if r[0] == "offtopic"]
    new_n = sum(1 for r in logged if r[2] > 0)
    off_new = sum(1 for r in off if r[2] > 0)
    complete = len(logged) == WINDOW and len(off) == len(OFF_TOPIC)
    return {
        "logged_total": len(logged),
        "offtopic_total": len(off),
        "replay_share": new_n / len(logged) if logged else 0.0,
        "offtopic_share": off_new / len(off) if off else 0.0,
        "logged_new": new_n,
        "offtopic_new": off_new,
        "passes": complete and new_n >= MIN_LOGGED_NEW and off_new <= MAX_OFFTOPIC_NEW,
    }


def mode_replay() -> int:
    window = baseline_window()
    os.makedirs(OUT_DIR, exist_ok=True)
    with open(QUERIES, "w", encoding="utf-8") as f:
        for _, _, _, q in window:
            f.write(json.dumps({"question": q, "group": "log"}) + "\n")
        for q in OFF_TOPIC:
            f.write(json.dumps({"question": q, "group": "offtopic"}) + "\n")

    binary = build_binary()
    # G5: the replay runs on a scratch COPY, never the source store.
    work = tempfile.mkdtemp(prefix="relation-share-store.", dir="/projects/_tmp")
    if not work or not os.path.isdir(work):
        print("FATAL: mkdtemp did not produce a directory", file=sys.stderr)
        return 2
    store = os.path.join(work, "store")
    rc = subprocess.run(["cp", "-a", CORPUS_SRC, store]).returncode
    if rc != 0:
        print("FAIL: cannot copy the corpus", file=sys.stderr)
        return 2
    print(f"scratch store copy (left in place): {store}")
    proc = subprocess.run([binary, store, QUERIES, "0", "--relation-share", REPLAY_TSV],
                          capture_output=True, text=True)
    sys.stdout.write(proc.stdout)
    if proc.returncode != 0:
        sys.stderr.write(proc.stderr)
        print(f"FAIL: entity_grade --relation-share exited {proc.returncode}", file=sys.stderr)
        return 2

    rows = load_replay(REPLAY_TSV)
    logged = [r for r in rows if r[0] == "log"]
    off = [r for r in rows if r[0] == "offtopic"]
    if len(logged) != WINDOW or len(off) != len(OFF_TOPIC):
        print(f"FAIL: replay rows {len(logged)} logged / {len(off)} off-topic, "
              f"expected {WINDOW} / {len(OFF_TOPIC)}", file=sys.stderr)
        return 2

    base_n = sum(1 for r in logged if r[1] > 0)
    new_n = sum(1 for r in logged if r[2] > 0)
    off_base = sum(1 for r in off if r[1] > 0)
    off_new = sum(1 for r in off if r[2] > 0)
    print(f"per-query TSV: {REPLAY_TSV}")
    print(f"logged queries, baseline (reader, max_entities=6) carry >=1 relation: "
          f"{base_n}/{WINDOW} ({100 * base_n / WINDOW:.1f}%)")
    print(f"logged queries, new (match_relations) carry >=1 relation           : "
          f"{new_n}/{WINDOW} ({100 * new_n / WINDOW:.1f}%)")
    print(f"off-topic queries, baseline carry >=1 relation: {off_base}/{len(off)}")
    print(f"off-topic queries, new carry >=1 relation     : {off_new}/{len(off)}")
    for _, base, new, q in off:
        print(f"  off-topic new_rels={new} baseline_rels={base}  {q}")

    ok = True
    if new_n < MIN_LOGGED_NEW:
        print(f"FAIL: {new_n}/{WINDOW} logged queries match, need >= {MIN_LOGGED_NEW}", file=sys.stderr)
        ok = False
    if off_new > MAX_OFFTOPIC_NEW:
        print(f"FAIL: {off_new}/{len(off)} off-topic queries match, allow <= {MAX_OFFTOPIC_NEW}"
              " -- the lane 'does it to everything'", file=sys.stderr)
        ok = False
    if ok:
        print("OK: replay share meets the frozen target and the off-topic control holds")
    return 0 if ok else 1


def mode_after_deploy(ts: str) -> int:
    firings = [f for f in read_firings() if f[0] >= ts]
    if len(firings) < WINDOW:
        print(f"FAIL: only {len(firings)} firings at or after {ts}, need {WINDOW}", file=sys.stderr)
        return 2
    window = firings[:WINDOW]
    got = classify(window)
    share = 100 * got["with_relations"] / WINDOW
    print(f"window: {len(window)} firings, first {window[0][0]}, last {window[-1][0]}")
    print(f"no graph block (0e)         : {got['no_graph']}")
    print(f"entities but zero relations : {got['zero_relations']}")
    print(f">=1 relation                : {got['with_relations']}")
    print(f"share carrying >=1 relation : {share:.1f}%  (need >= 60%)")
    return 0 if share >= 60.0 else 1


def main() -> int:
    args = sys.argv[1:]
    if args == ["--log"]:
        return mode_log()
    if args == ["--replay"]:
        return mode_replay()
    if len(args) == 2 and args[0] == "--after-deploy":
        return mode_after_deploy(args[1])
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())
