#!/usr/bin/env bash
# spec-24 R3 — the graph-lane's `exclude_keys` mechanism must let a caller
# merge base search results with graph-lane results and get zero duplicate
# keys, with every returned lane item labelled by the entity/entities that
# led to it.
#
#   build (--features entity-graph,llm)
#     -> serve /projects/_tmp/c48-corpus on a spare port, flag ON
#     -> GET /v1/memory/workspace/search?q=pi&k=10             (base keys)
#     -> GET /v1/memory/workspace/graph-lane?q=pi&k=10&exclude_keys=<base keys>
#     -> assert: no returned lane key is in the excluded set
#     -> assert: every lane item has a non-empty matched_entities label
#     -> assert: concatenating base keys + lane keys has zero duplicates
#     -> kill the service
#
# Usage: specs/checks/24-union-dedup.sh [data_dir]

set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$REPO" || exit 1

DATA_DIR="${1:-/projects/_tmp/c48-corpus}"
export PATH="/usr/local/cargo/bin:$PATH"

case "$DATA_DIR" in
  /home/*/.local/share/amem*)
    echo "REFUSING: $DATA_DIR looks like a production store path" >&2
    exit 1
    ;;
esac

FAILURES=0
fail() {
  echo "FAIL: $1" >&2
  FAILURES=$((FAILURES + 1))
}

SERVER_PID=""
cleanup() {
  if [ -n "$SERVER_PID" ] && kill -0 "$SERVER_PID" 2>/dev/null; then
    kill "$SERVER_PID" 2>/dev/null
    wait "$SERVER_PID" 2>/dev/null
  fi
}
trap cleanup EXIT

echo "=============== spec-24 R3: union dedup via exclude_keys ==============="
echo "data_dir : $DATA_DIR"

echo
echo "--- 1. cargo build --release --features entity-graph,llm -p agent-memory-server ---"
if ! cargo build --release --features entity-graph,llm -p agent-memory-server; then
  fail "release build"
  exit 1
fi
AMEM="$REPO/target/release/amem"
[ -x "$AMEM" ] || { fail "binary not found at $AMEM"; exit 1; }

wait_for_health() {
  local port="$1" tries=0
  while [ "$tries" -lt 100 ]; do
    if curl -sf "http://127.0.0.1:$port/v1/health" >/dev/null 2>&1; then
      return 0
    fi
    tries=$((tries + 1))
    sleep 0.2
  done
  return 1
}

PORT=$((20000 + (RANDOM % 20000)))
echo
echo "--- 2. serve on port $PORT ---"
AGENT_MEMORY_ENTITY_GRAPH="true" \
  "$AMEM" --data-dir "$DATA_DIR" --bind-addr 127.0.0.1 --bind-port "$PORT" \
  >"/tmp/amem-24-union-dedup.log" 2>&1 &
SERVER_PID=$!

if ! wait_for_health "$PORT"; then
  fail "server did not answer /v1/health on port $PORT"
  cat "/tmp/amem-24-union-dedup.log" >&2
  exit 1
fi
echo "health: OK on port $PORT"

Q="pi"
echo
echo "--- 3. base search q='$Q' k=10 ---"
SEARCH_BODY="$(curl -s "http://127.0.0.1:$PORT/v1/memory/workspace/search?q=$Q&k=10")"
echo "$SEARCH_BODY"
BASE_KEYS="$(printf '%s' "$SEARCH_BODY" | python3 -c 'import json,sys; d=json.load(sys.stdin); print("\n".join(r["key"] for r in d["results"]))')"
echo "base keys:"
echo "$BASE_KEYS"

EXCLUDE_PARAM="$(printf '%s' "$BASE_KEYS" | python3 -c 'import sys,urllib.parse; print(urllib.parse.quote(",".join(l for l in sys.stdin.read().splitlines() if l)))')"

echo
echo "--- 4. graph-lane q='$Q' k=10 exclude_keys=<base keys> ---"
LANE_URL="http://127.0.0.1:$PORT/v1/memory/workspace/graph-lane?q=$Q&k=10&exclude_keys=$EXCLUDE_PARAM"
LANE_BODY="$(curl -s "$LANE_URL")"
echo "$LANE_BODY"

python3 - "$LANE_BODY" "$BASE_KEYS" <<'PYEOF'
import json, sys

lane_body = sys.argv[1]
base_keys = set(l for l in sys.argv[2].splitlines() if l)

d = json.loads(lane_body)
items = d["items"]
lane_keys = [it["key"] for it in items]

failures = 0

overlap = set(lane_keys) & base_keys
if overlap:
    print(f"FAIL: lane returned keys already in base results: {overlap}")
    failures += 1
else:
    print(f"OK: no overlap between lane keys ({len(lane_keys)}) and base keys ({len(base_keys)})")

unlabelled = [it["key"] for it in items if not it.get("matched_entities")]
if unlabelled:
    print(f"FAIL: lane items with empty matched_entities label: {unlabelled}")
    failures += 1
else:
    print(f"OK: every lane item ({len(items)}) carries a non-empty matched_entities label")

merged = list(base_keys) + lane_keys
if len(merged) != len(set(merged)):
    print("FAIL: concatenated base+lane keys contain a duplicate")
    failures += 1
else:
    print(f"OK: concatenated base ({len(base_keys)}) + lane ({len(lane_keys)}) = {len(merged)} unique keys, zero duplicates")

sys.exit(1 if failures else 0)
PYEOF
if [ $? -ne 0 ]; then
  fail "union-dedup python assertions failed (see output above)"
fi

kill "$SERVER_PID" 2>/dev/null
wait "$SERVER_PID" 2>/dev/null
SERVER_PID=""

echo
echo "=============== summary ==============="
if [ "$FAILURES" -eq 0 ]; then
  echo "ALL CHECKS PASSED"
  exit 0
fi
echo "$FAILURES check(s) FAILED"
exit 1
