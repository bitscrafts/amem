#!/usr/bin/env bash
# spec-24 R4 — THE FROZEN HARM GATE (the acceptance criterion): the graph
# lane must gain more items than it loses under the merge rule
#
#   merged(base_topK, lane_items, K) = base_topK UNCHANGED in their original
#   positions, PLUS lane items (in the lane's own rank order, excluding any
#   key already in base_topK) APPENDED AFTER position K
#
# — see `crates/core/examples/graph_lane_harm_gate.rs`'s module doc for why
# this is the ONE merge under test, and why `lost` is structurally 0 by this
# design (that is the whole point of the union architecture: it can only add
# candidates, never perturb the base ranking).
#
# Runs on a COPY of the store (/projects/_tmp/c48-corpus by default), never
# the live one, against the FROZEN 40-question gold set
# (/projects/_tmp/eval-questions.jsonl).
#
# Exit code: nonzero if `lost > 0` (a real bug -- the cannot-harm property
# broke) OR `lost == 0 AND gained == 0` (the lane measurably does nothing --
# not shippable, and a null result must be visible, not silently green).
#
# Usage: specs/checks/24-harm-gate.sh [data_dir] [questions.jsonl] [K]

set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$REPO" || exit 1

DATA_DIR="${1:-/projects/_tmp/c48-corpus}"
QUESTIONS="${2:-/projects/_tmp/eval-questions.jsonl}"
K="${3:-10}"
export PATH="/usr/local/cargo/bin:$PATH"

case "$DATA_DIR" in
  /home/*/.local/share/amem*)
    echo "REFUSING: $DATA_DIR looks like a production store path" >&2
    exit 1
    ;;
esac

echo "=============== spec-24 R4: THE HARM GATE ==============="
echo "data_dir  : $DATA_DIR"
echo "questions : $QUESTIONS"
echo "K         : $K"
echo

echo "--- build (release, --features entity-graph,fastembed-onnx) ---"
if ! cargo build --release -p agent-memory-core --features entity-graph,fastembed-onnx \
    --example graph_lane_harm_gate; then
  echo "FAIL: build" >&2
  exit 1
fi

BIN="$REPO/target/release/examples/graph_lane_harm_gate"
[ -x "$BIN" ] || { echo "FAIL: binary not found at $BIN" >&2; exit 1; }

echo
echo "--- run ---"
"$BIN" "$DATA_DIR" "$QUESTIONS" "$K"
RC=$?

echo
echo "=============== summary ==============="
if [ "$RC" -eq 0 ]; then
  echo "ALL CHECKS PASSED (gate exit 0: lost=0, gained>0)"
else
  echo "FAILED (gate exit $RC -- see output above)"
fi
exit "$RC"
