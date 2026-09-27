#!/usr/bin/env bash
# specs/checks/13-extract-via-claude.sh — spec-13 R2.
#
# Drives the 282 pending extractions through the Claude Code CLI (sonnet)
# instead of the usual cloud provider (100% of its weekly quota, measured).
# Splits `pending-prompts.jsonl` into batches of BATCH_SIZE, dispatches one
# `claude -p` call per batch that has no valid output yet, verifies each
# batch's output (line count + JSON validity) before accepting it, retries
# once on failure, and records twice-failed batches in failed.txt.
#
# Idempotent and resumable: re-running processes exactly the batches still
# missing a valid output file. This script calls no HTTP endpoint of its
# own at all -- the Claude Code CLI is the only model in play.
set -uo pipefail

export PATH="/usr/local/cargo/bin:/root/.local/bin:/usr/bin:/bin:/usr/local/bin"
CLAUDE_BIN="${CLAUDE_BIN:-/root/.local/bin/claude}"
MODEL="${MODEL:-sonnet}"
EFFORT="${EFFORT:-high}"
MAX_TURNS="${MAX_TURNS:-30}"
# Named constant (spec-13 architecture: "Key decision — batches of 5, not 1"),
# settable without touching anything else.
BATCH_SIZE="${BATCH_SIZE:-5}"
REPO="${REPO:-/projects/amem}"
EG_DIR="${EG_DIR:-/projects/_tmp/eg}"
PENDING="${PENDING:-$EG_DIR/pending-prompts.jsonl}"
BATCH_DIR="$EG_DIR/batches"
OUT_DIR="$EG_DIR/out"
LOG_DIR="$EG_DIR/logs"
FAILED="$EG_DIR/failed.txt"
BRIEF="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/13-extract-brief.md"
# How many batches this ONE invocation will dispatch before returning --
# lets the caller re-invoke this idempotent script in bounded chunks instead
# of one unbounded run.
MAX_DISPATCH="${MAX_DISPATCH:-1000000}"

[ -x "$CLAUDE_BIN" ] || { echo "FATAL: claude not found at $CLAUDE_BIN" >&2; exit 1; }
[ -f "$PENDING" ] || { echo "FATAL: pending file not found: $PENDING" >&2; exit 1; }
[ -f "$BRIEF" ] || { echo "FATAL: brief not found: $BRIEF" >&2; exit 1; }

mkdir -p "$BATCH_DIR" "$OUT_DIR" "$LOG_DIR"

# --- split into batches (idempotent: only if the batch dir is empty) -------
if [ -z "$(ls -A "$BATCH_DIR" 2>/dev/null)" ]; then
  split -l "$BATCH_SIZE" -d -a 4 --additional-suffix=.jsonl "$PENDING" "$BATCH_DIR/batch-"
fi

total_lines=$(wc -l < "$PENDING")
n_batches=$(find "$BATCH_DIR" -maxdepth 1 -name 'batch-*.jsonl' | wc -l)
echo "total_pending_lines	$total_lines"
echo "batch_size	$BATCH_SIZE"
echo "batches	$n_batches"

# Every line in $2 must be valid JSON, and $2's line count must equal $1's.
verify_batch() {
  local in="$1" out="$2"
  [ -s "$out" ] || return 1
  local n_in n_out
  n_in=$(wc -l < "$in")
  n_out=$(wc -l < "$out")
  [ "$n_in" -eq "$n_out" ] || return 1
  python3 - "$out" <<'PYEOF'
import json, sys
with open(sys.argv[1]) as f:
    for line in f:
        line = line.strip()
        if not line:
            sys.exit(1)
        json.loads(line)
PYEOF
}

dispatch_batch() {
  local batch="$1" out="$2" extra="$3" log="$4"
  local prompt
  prompt="$(cat "$BRIEF")

BATCH INPUT FILE (read it with the Read tool): $batch
Write your output to EXACTLY this path (use the Write tool; create it, overwrite if present): $out
$extra"
  ( cd "$REPO" && "$CLAUDE_BIN" -p "$prompt" \
      --model "$MODEL" --effort "$EFFORT" \
      --allowedTools "Read,Write" \
      --dangerously-skip-permissions \
      --max-turns "$MAX_TURNS" \
      --output-format stream-json --verbose \
      > "$log" 2>"${log%.log}.err" )
}

ok=0
retried=0
failed=0
already_done=0
dispatched=0

for batch in "$BATCH_DIR"/batch-*.jsonl; do
  [ -f "$batch" ] || continue
  name="$(basename "$batch" .jsonl)"
  out="$OUT_DIR/$name.jsonl"

  if verify_batch "$batch" "$out"; then
    already_done=$((already_done + 1))
    continue
  fi

  if [ "$dispatched" -ge "$MAX_DISPATCH" ]; then
    break
  fi

  echo "dispatching	$name"
  dispatch_batch "$batch" "$out" "" "$LOG_DIR/$name.log"
  dispatched=$((dispatched + 1))

  if verify_batch "$batch" "$out"; then
    ok=$((ok + 1))
    continue
  fi

  echo "retrying	$name"
  retried=$((retried + 1))
  dispatch_batch "$batch" "$out" "

PREVIOUS ATTEMPT FAILED validation: either the output had the wrong number of
lines, or a line was not valid JSON. Re-read the batch input file and write
ONE valid JSON object per input line, in order, to the exact output path
above, and NOTHING else in that file." "$LOG_DIR/$name-retry.log"

  if verify_batch "$batch" "$out"; then
    ok=$((ok + 1))
  else
    failed=$((failed + 1))
    echo "$name" >> "$FAILED"
  fi
done

echo "batches_already_done	$already_done"
echo "batches_dispatched	$dispatched"
echo "batches_ok	$ok"
echo "batches_retried	$retried"
echo "batches_failed	$failed"
if [ -f "$FAILED" ]; then
  echo "failed_list	$FAILED"
  echo "failed_count	$(wc -l < "$FAILED")"
fi

remaining=$(find "$BATCH_DIR" -maxdepth 1 -name 'batch-*.jsonl' | wc -l)
remaining_done=0
for batch in "$BATCH_DIR"/batch-*.jsonl; do
  [ -f "$batch" ] || continue
  name="$(basename "$batch" .jsonl)"
  out="$OUT_DIR/$name.jsonl"
  verify_batch "$batch" "$out" && remaining_done=$((remaining_done + 1))
done
echo "batches_valid_total	$remaining_done/$remaining"

if [ "$remaining_done" -lt "$remaining" ]; then
  echo "RUN OUTCOME: task=13-extract-via-claude verdict=INCOMPLETE rc=1"
  exit 1
fi
if [ "$failed" -gt 0 ]; then
  echo "RUN OUTCOME: task=13-extract-via-claude verdict=FAILED_BATCHES rc=1"
  exit 1
fi
echo "RUN OUTCOME: task=13-extract-via-claude verdict=OK rc=0"
exit 0
