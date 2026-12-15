#!/usr/bin/env bash
# spec-27 R7: dump the `reader` and `lane-rel` G5 arms from ONE fresh store
# copy, and assert the harness invariants that make judging lane-rel
# trustworthy. Uses the 26h-arms-dump.sh pattern.
#
#   (a) the `reader` dump is byte-identical to the on-record
#       /projects/_tmp/eg/g5-inputs.jsonl.
#   (b) lane-rel's base_material equals the reader dump's, question by
#       question.
#   (c) every lane-rel graph_material STARTS WITH its base_material.
#   (d) lane-rel differs from lane-h{DEFAULT_HOPS} on >=1 question -- the
#       relation switch is live, not the same output under a new name.
#   (e) lane-h{DEFAULT_HOPS}, re-dumped here, is byte-identical to its
#       spec-26 dump -- the entity-only lane arm is unchanged by this spec.
#
# Appends lane-rel's stats row (with its own header line) to
# /projects/_tmp/g5-arms/dump-stats.tsv, after a timestamped backup copy. The
# stats include the mean relations in the material and the mean
# RelationMatchStats counters.
#
# G4: never writes lane-h*/ or reader/ under /projects/_tmp/g5-arms (the
# lane-h re-dump goes to the scratch dir). G5: runs on a scratch COPY of the
# store, made fresh under mktemp -d this run; never touches
# /projects/_tmp/c48-corpus itself or a live store. Leaves the scratch copy in
# place.
#
# Usage: specs/checks/27r-arm-dump.sh

set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$REPO" || exit 1
export PATH="/usr/local/cargo/bin:$PATH"

CORPUS_SRC="/projects/_tmp/c48-corpus"
QUESTIONS="/projects/_tmp/eval-questions.jsonl"
BASELINE_INPUTS="/projects/_tmp/eg/g5-inputs.jsonl"
ARMS_DIR="/projects/_tmp/g5-arms"
DEFAULT_HOPS="$(grep -oP 'pub const DEFAULT_HOPS: u8 = \K[0-9]+' crates/core/src/graph_retrieval.rs)"
[ -n "$DEFAULT_HOPS" ] || { echo "FATAL: DEFAULT_HOPS not found" >&2; exit 1; }
LANE_ARM="lane-h$DEFAULT_HOPS"

echo "=============== spec-27 R7: dump reader + lane-rel (comparison arm: $LANE_ARM) ==============="

echo "--- build (debug, --features entity-graph,llm; no release build) ---"
if ! cargo build -p agent-memory-core --example entity_grade --features entity-graph,llm; then
  echo "FAIL: build" >&2
  exit 1
fi
BIN="$REPO/target/debug/examples/entity_grade"
[ -x "$BIN" ] || { echo "FAIL: binary not found at $BIN" >&2; exit 1; }

echo
echo "--- scratch store copy ---"
W="$(mktemp -d /projects/_tmp/g5-arms-27r-store.XXXXXX)"
if [ -z "$W" ] || [ ! -d "$W" ]; then
  echo "FATAL: mktemp -d did not produce a directory" >&2
  exit 1
fi
echo "W=$W"
cp -a "$CORPUS_SRC" "$W/store"
mkdir -p "$W/out"

echo
echo "--- dump arms ---"
FAIL=0
dump() { # <arm> <out.jsonl> <log>
  "$BIN" "$W/store" "$QUESTIONS" 40 --graph-arm "$1" --dump-inputs "$2" > "$3" 2>&1
  local rc=$?
  if [ $rc -ne 0 ] || [ ! -s "$2" ]; then
    echo "FAIL: entity_grade --graph-arm $1 --dump-inputs exited $rc (or wrote nothing)" >&2
    tail -n 40 "$3" >&2
    exit 1
  fi
}
READER_OUT="$ARMS_DIR/reader/inputs.jsonl"
mkdir -p "$ARMS_DIR/reader" "$ARMS_DIR/lane-rel"
dump reader "$READER_OUT" "$ARMS_DIR/reader/dump.log"
dump lane-rel "$ARMS_DIR/lane-rel/inputs.jsonl" "$ARMS_DIR/lane-rel/dump.log"
dump "$LANE_ARM" "$W/out/$LANE_ARM.inputs.jsonl" "$W/out/$LANE_ARM.dump.log"

echo
echo "--- invariants ---"
echo "(a) reader dump byte-identical to $BASELINE_INPUTS"
if cmp -s "$READER_OUT" "$BASELINE_INPUTS"; then
  echo "OK (a)"
else
  echo "FAIL (a): reader dump differs from the on-record baseline" >&2
  FAIL=1
fi

echo "(e) re-dumped $LANE_ARM byte-identical to its spec-26 dump"
if cmp -s "$W/out/$LANE_ARM.inputs.jsonl" "$ARMS_DIR/$LANE_ARM/inputs.jsonl"; then
  echo "OK (e)"
else
  echo "FAIL (e): $LANE_ARM no longer matches its spec-26 dump" >&2
  FAIL=1
fi

python3 - "$ARMS_DIR" "$W/out/$LANE_ARM.inputs.jsonl" "$LANE_ARM" <<'PYEOF'
import json
import sys

arms_dir, lane_path, lane_arm = sys.argv[1:4]

def load(path):
    rows = {}
    with open(path) as f:
        for line in f:
            line = line.strip()
            if line:
                d = json.loads(line)
                rows[int(d["id"])] = d
    return rows

reader = load(f"{arms_dir}/reader/inputs.jsonl")
rel = load(f"{arms_dir}/lane-rel/inputs.jsonl")
lane = load(lane_path)
fail = False

b_bad = [q for q, r in reader.items() if q not in rel or rel[q]["base_material"] != r["base_material"]]
if b_bad:
    print(f"FAIL (b): lane-rel base_material differs from reader's on ids {b_bad}", file=sys.stderr)
    fail = True
else:
    print("OK (b): lane-rel's base_material equals reader's, question by question")

c_bad = [q for q, r in rel.items() if not r["graph_material"].startswith(r["base_material"])]
if c_bad:
    print(f"FAIL (c): lane-rel graph_material does not start with base_material on ids {c_bad}", file=sys.stderr)
    fail = True
else:
    print("OK (c): every lane-rel graph_material starts with its base_material")

d_diff = [q for q in rel if rel[q]["graph_material"] != lane.get(q, {}).get("graph_material")]
if not d_diff:
    print(f"FAIL (d): lane-rel is byte-identical to {lane_arm} on every question -- the switch is not live", file=sys.stderr)
    fail = True
else:
    print(f"OK (d): lane-rel differs from {lane_arm} on {len(d_diff)}/{len(rel)} questions")

sys.exit(1 if fail else 0)
PYEOF
[ $? -ne 0 ] && FAIL=1

echo
echo "--- lane-rel dump-mode stats (entity_grade's key<TAB>value lines) ---"
LOG="$ARMS_DIR/lane-rel/dump.log"
get() { grep -P "^${1}\t" "$LOG" | tail -n1 | cut -f2; }
cat "$LOG" | grep -P '^(hops|mean_[a-z_]+|lat_ms_[a-z0-9]+)\t'

STATS="$ARMS_DIR/dump-stats.tsv"
if [ -f "$STATS" ]; then
  cp -a "$STATS" "$STATS.bak-$(date +%s)"
fi
TMP_STATS="$W/out/dump-stats.tsv"
{
  [ -f "$STATS" ] && grep -v -P '^lane-rel\t|mean_relations_in_material' "$STATS"
  printf 'arm\tmean_graph_chars\tmean_candidates\tmean_seeds\tmean_fanout_capped\tmean_frontier_capped\tmean_hub_items_skipped\tmean_candidates_capped\tlat_ms_mean\tlat_ms_p95\thops\tmean_relations_in_material\tmean_relation_terms\tmean_common_terms_ignored\tmean_relations_matched\tmean_relations_capped\tmean_zero_evidence_skipped\tmean_no_live_evidence\n'
  printf 'lane-rel'
  for k in mean_graph_chars mean_candidates mean_seeds mean_fanout_capped mean_frontier_capped mean_hub_items_skipped mean_candidates_capped lat_ms_mean lat_ms_p95 hops mean_relations_in_material mean_relation_terms mean_common_terms_ignored mean_relations_matched mean_relations_capped mean_zero_evidence_skipped mean_no_live_evidence; do
    printf '\t%s' "$(get "$k")"
  done
  printf '\n'
} > "$TMP_STATS"
mv "$TMP_STATS" "$STATS"
echo
echo "appended lane-rel row to $STATS (backup beside it)"
tail -n 3 "$STATS"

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
