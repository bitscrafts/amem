#!/usr/bin/env bash
# spec-26 R10: dump all four G5 arms (reader, lane-h1, lane-h2, lane-h3) from
# ONE fresh store copy, and assert the harness invariants that make the
# per-arm judging in g5-arm-run.sh trustworthy:
#
#   (a) the `reader` dump is byte-identical to the on-record
#       /projects/_tmp/eg/g5-inputs.jsonl -- the harness is reproducing the
#       SAME baseline, not a drifted one.
#   (b) every arm's base_material equals the reader dump's, question by
#       question -- the only thing that may differ between arms is
#       graph_material.
#   (c) every arm's graph_material STARTS WITH its base_material -- the
#       append-only property at material level (spec-26's union-append
#       design, never a re-rank of base).
#   (d) lane-h1 differs from reader on at least one question -- proves the
#       arm switch is actually live, not silently building the same output
#       under a different name.
#
# Then writes IDENTICAL_TO markers (spec-26 R11: an arm whose graph_material
# is byte-identical to lane-h1's for EVERY question is not separately judged
# -- it inherits lane-h1's verdict, saving ~35 minutes of judge calls), and
# prints the per-arm dump-mode stats `entity_grade --dump-inputs` already
# emitted as `key<TAB>value` lines, plus the count of questions whose
# material differs from lane-h1, into
# /projects/_tmp/g5-arms/dump-stats.tsv (consumed by
# specs/checks/26h-default-hops.py).
#
# G5/G12: runs on a scratch COPY of the store, made fresh under mktemp -d
# this run; never touches /projects/_tmp/c48-corpus itself or a live store.
# Leaves the scratch copy in place -- the orchestrator removes it.
#
# Usage: specs/checks/26h-arms-dump.sh

set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$REPO" || exit 1
export PATH="/usr/local/cargo/bin:$PATH"

CORPUS_SRC="/projects/_tmp/c48-corpus"
QUESTIONS="/projects/_tmp/eval-questions.jsonl"
BASELINE_INPUTS="/projects/_tmp/eg/g5-inputs.jsonl"
ARMS_DIR="/projects/_tmp/g5-arms"
ARMS=(reader lane-h1 lane-h2 lane-h3)

echo "=============== spec-26 R10: dump all four G5 arms ==============="

echo "--- build (debug, --features entity-graph,llm; G11: no release build) ---"
if ! cargo build -p agent-memory-core --example entity_grade --features entity-graph,llm; then
  echo "FAIL: build" >&2
  exit 1
fi
BIN="$REPO/target/debug/examples/entity_grade"
[ -x "$BIN" ] || { echo "FAIL: binary not found at $BIN" >&2; exit 1; }

echo
echo "--- scratch store copy ---"
W="$(mktemp -d /projects/_tmp/g5-arms-store.XXXXXX)"
if [ -z "$W" ] || [ ! -d "$W" ]; then
  echo "FATAL: mktemp -d did not produce a directory" >&2
  exit 1
fi
echo "W=$W"
cp -a "$CORPUS_SRC" "$W/store"

mkdir -p "$ARMS_DIR"

echo
echo "--- dump each arm ---"
for arm in "${ARMS[@]}"; do
  out_dir="$ARMS_DIR/$arm"
  mkdir -p "$out_dir"
  echo "[$arm] dumping -> $out_dir/inputs.jsonl"
  "$BIN" "$W/store" "$QUESTIONS" 40 --graph-arm "$arm" --dump-inputs "$out_dir/inputs.jsonl" \
    > "$out_dir/dump.log" 2>&1
  rc=$?
  if [ $rc -ne 0 ]; then
    echo "FAIL: entity_grade --graph-arm $arm --dump-inputs exited $rc" >&2
    tail -n 40 "$out_dir/dump.log" >&2
    exit 1
  fi
  if [ ! -s "$out_dir/inputs.jsonl" ]; then
    echo "FAIL: $out_dir/inputs.jsonl is empty" >&2
    exit 1
  fi
done

echo
echo "--- invariants ---"
FAIL=0

echo "(a) reader dump byte-identical to $BASELINE_INPUTS"
if ! cmp -s "$ARMS_DIR/reader/inputs.jsonl" "$BASELINE_INPUTS"; then
  echo "FAIL (a): reader dump differs from the on-record baseline" >&2
  diff <(head -c 2000 "$ARMS_DIR/reader/inputs.jsonl") <(head -c 2000 "$BASELINE_INPUTS") >&2 || true
  FAIL=1
else
  echo "OK (a)"
fi

python3 - "$ARMS_DIR" "${ARMS[@]}" <<'PYEOF'
import json
import sys

arms_dir = sys.argv[1]
arms = sys.argv[2:]

def load(arm):
    path = f"{arms_dir}/{arm}/inputs.jsonl"
    rows = {}
    with open(path) as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            d = json.loads(line)
            rows[int(d["id"])] = d
    return rows

by_arm = {arm: load(arm) for arm in arms}
reader = by_arm["reader"]

fail = False

# (b) base_material identical to reader's, question by question.
for arm in arms:
    rows = by_arm[arm]
    for qid, r in reader.items():
        if qid not in rows:
            print(f"FAIL (b): arm={arm} missing question id={qid}", file=sys.stderr)
            fail = True
            continue
        if rows[qid]["base_material"] != r["base_material"]:
            print(f"FAIL (b): arm={arm} id={qid} base_material differs from reader's", file=sys.stderr)
            fail = True
if not fail:
    print("OK (b): every arm's base_material equals reader's, question by question")

# (c) graph_material starts with base_material, for every arm/question.
c_fail = False
for arm in arms:
    for qid, r in by_arm[arm].items():
        if not r["graph_material"].startswith(r["base_material"]):
            print(f"FAIL (c): arm={arm} id={qid} graph_material does not start with base_material", file=sys.stderr)
            c_fail = True
            fail = True
if not c_fail:
    print("OK (c): every arm's graph_material starts with its base_material")

# (d) lane-h1 differs from reader on at least one question.
lane_h1 = by_arm["lane-h1"]
differs = [qid for qid in reader if lane_h1.get(qid, {}).get("graph_material") != reader[qid]["graph_material"]]
if not differs:
    print("FAIL (d): lane-h1 is byte-identical to reader on every question -- the arm switch is not live", file=sys.stderr)
    fail = True
else:
    print(f"OK (d): lane-h1 differs from reader on {len(differs)}/{len(reader)} questions")

# IDENTICAL_TO markers (R11): an arm whose graph_material is byte-identical
# to lane-h1's for EVERY question inherits lane-h1's verdict.
q_differs_from_h1 = {}
for arm in ("lane-h2", "lane-h3"):
    rows = by_arm[arm]
    diffs = [qid for qid in lane_h1 if rows.get(qid, {}).get("graph_material") != lane_h1[qid]["graph_material"]]
    q_differs_from_h1[arm] = len(diffs)
    marker_path = f"{arms_dir}/{arm}/IDENTICAL_TO"
    if len(diffs) == 0:
        with open(marker_path, "w") as f:
            f.write("lane-h1\n")
        print(f"{arm}: IDENTICAL_TO lane-h1 written (0/{len(lane_h1)} questions differ)")
    else:
        try:
            import os
            os.remove(marker_path)
        except FileNotFoundError:
            pass
        print(f"{arm}: differs from lane-h1 on {len(diffs)}/{len(lane_h1)} questions -- will be judged separately")

with open(f"{arms_dir}/q_differs_from_h1.json", "w") as f:
    json.dump(q_differs_from_h1, f)

sys.exit(1 if fail else 0)
PYEOF
PY_RC=$?
[ $PY_RC -ne 0 ] && FAIL=1

echo
echo "--- per-arm dump-mode stats (from entity_grade's key<TAB>value lines) ---"
{
  printf 'arm\tmean_graph_chars\tmean_candidates\tmean_seeds\tmean_fanout_capped\tmean_frontier_capped\tmean_hub_items_skipped\tmean_candidates_capped\tlat_ms_mean\tlat_ms_p95\n'
  for arm in "${ARMS[@]}"; do
    log="$ARMS_DIR/$arm/dump.log"
    get() { grep -P "^${1}\t" "$log" | tail -n1 | cut -f2; }
    printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' \
      "$arm" \
      "$(get mean_graph_chars)" \
      "$(get mean_candidates)" \
      "$(get mean_seeds)" \
      "$(get mean_fanout_capped)" \
      "$(get mean_frontier_capped)" \
      "$(get mean_hub_items_skipped)" \
      "$(get mean_candidates_capped)" \
      "$(get lat_ms_mean)" \
      "$(get lat_ms_p95)"
  done
} > "$ARMS_DIR/dump-stats.tsv"
cat "$ARMS_DIR/dump-stats.tsv"

echo
echo "scratch store copy left in place: $W"

echo
echo "=============== summary ==============="
if [ "$FAIL" -eq 0 ]; then
  echo "ALL CHECKS PASSED"
  exit 0
fi
echo "FAILED: see output above"
exit 1
