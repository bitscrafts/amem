#!/usr/bin/env bash
# specs/checks/13-grade-via-claude.sh — spec-13 R5.
#
# Drives the judged G5 through the Claude Code CLI (sonnet): per question,
# answer-from-base, answer-from-graph, then a FRESH blind scoring call with
# the A/B order chosen and recorded by THIS driver (never the model). Appends
# to scores.jsonl (append-only, resumable), then runs
# `entity_grade --ingest-scores`, which does the swap resolution and the
# CLEAN gate arithmetic in the one tested Rust place.
#
# This script calls no HTTP endpoint of its own at all -- every model call in
# this pipeline goes through the Claude Code CLI, and no other provider.
set -uo pipefail

export PATH="/usr/local/cargo/bin:/root/.local/bin:/usr/bin:/bin:/usr/local/bin"
CLAUDE_BIN="${CLAUDE_BIN:-/root/.local/bin/claude}"
MODEL="${MODEL:-sonnet}"
EFFORT="${EFFORT:-high}"
REPO="${REPO:-/projects/amem}"
EG_DIR="${EG_DIR:-/projects/_tmp/eg}"
INPUTS="${INPUTS:-$EG_DIR/g5-inputs.jsonl}"
SCORES="${SCORES:-$EG_DIR/scores.jsonl}"
GRADE_LOG_DIR="${GRADE_LOG_DIR:-$EG_DIR/grade-logs}"
DATA_DIR="${DATA_DIR:-/projects/_tmp/c48-corpus}"
QFILE="${QFILE:-/projects/_tmp/eval-questions.jsonl}"
N="${N:-40}"
MAX_RETRIES="${MAX_RETRIES:-1}"
ENTITY_GRADE_BIN="${ENTITY_GRADE_BIN:-$REPO/target/release/examples/entity_grade}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

[ -x "$CLAUDE_BIN" ] || { echo "FATAL: claude not found at $CLAUDE_BIN" >&2; exit 1; }
[ -f "$INPUTS" ] || {
  echo "FATAL: inputs not found: $INPUTS -- run entity_grade --dump-inputs first" >&2
  exit 1
}
[ -x "$ENTITY_GRADE_BIN" ] || {
  echo "FATAL: entity_grade binary not found/executable: $ENTITY_GRADE_BIN" >&2
  exit 1
}

echo "== judging (Claude Code CLI, model=$MODEL) =="
CLAUDE_BIN="$CLAUDE_BIN" MODEL="$MODEL" EFFORT="$EFFORT" \
  INPUTS="$INPUTS" SCORES="$SCORES" GRADE_LOG_DIR="$GRADE_LOG_DIR" MAX_RETRIES="$MAX_RETRIES" \
  python3 "$SCRIPT_DIR/13-grade-via-claude.py"
judge_rc=$?

echo
echo "== raw scores table =="
if [ -f "$SCORES" ]; then
  python3 - "$SCORES" <<'PYEOF'
import json, sys
with open(sys.argv[1]) as f:
    for line in f:
        line = line.strip()
        if not line:
            continue
        r = json.loads(line)
        b, g = r["base"], r["graph"]
        if r.get("swap"):
            b, g = g, b
        print(f"  [{r['id']}] base={b:.1f} graph={g:.1f} delta={g-b:+.1f}{' (order swapped)' if r.get('swap') else ''}")
PYEOF
fi

if [ "$judge_rc" -ne 0 ]; then
  echo
  echo "RUN OUTCOME: task=13-grade-via-claude verdict=JUDGING_INCOMPLETE rc=$judge_rc"
  exit "$judge_rc"
fi

echo
echo "== entity_grade --ingest-scores (the gate, computed in Rust) =="
cd "$REPO" || exit 1
"$ENTITY_GRADE_BIN" "$DATA_DIR" "$QFILE" "$N" --ingest-scores "$SCORES"
gate_rc=$?

if [ "$gate_rc" -ne 0 ]; then
  echo "RUN OUTCOME: task=13-grade-via-claude verdict=GATE_INCOMPLETE rc=$gate_rc"
  exit "$gate_rc"
fi
echo "RUN OUTCOME: task=13-grade-via-claude verdict=OK rc=0"
exit 0
