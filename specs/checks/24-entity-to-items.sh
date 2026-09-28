#!/usr/bin/env bash
# spec-24 R1 — the edge is walked correctly: every item the graph-lane
# returns must be attributable to a matched entity's `.items` field, and
# `entity_count` must match the number of labels on that item. Cross-checked
# against `/graph-context`'s own matched-entity set for the SAME query (both
# routes run the same `entity_reader::context_for_query` match under the
# hood), so this is a real-store, real-HTTP proof, not a synthetic fixture.
#
#   build (--features entity-graph,llm)
#     -> serve /projects/_tmp/c48-corpus on a spare port, flag ON
#     -> GET /v1/memory/workspace/graph-context?q=<X>  -> matched entity names
#     -> GET /v1/memory/workspace/graph-lane?q=<X>&k=<big>
#     -> assert: every lane item's matched_entities is a SUBSET of the
#        graph-context matched entity names (same query, same match rule)
#     -> assert: entity_count == len(matched_entities) for every item
#     -> assert: items are ordered by entity_count descending (ties allowed)
#     -> assert: the lane is non-empty (the query was chosen to match)
#     -> kill the service
#
# Usage: specs/checks/24-entity-to-items.sh [data_dir]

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

echo "=============== spec-24 R1: entity.items is walked correctly ==============="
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
  >"/tmp/amem-24-entity-to-items.log" 2>&1 &
SERVER_PID=$!

if ! wait_for_health "$PORT"; then
  fail "server did not answer /v1/health on port $PORT"
  cat "/tmp/amem-24-entity-to-items.log" >&2
  exit 1
fi
echo "health: OK on port $PORT"

Q="agent memory"
echo
echo "--- 3. graph-context q='$Q' (matched entities) ---"
CTX_BODY="$(curl -s "http://127.0.0.1:$PORT/v1/memory/workspace/graph-context?q=$(printf '%s' "$Q" | sed 's/ /%20/g')&k=50")"
echo "$CTX_BODY"

echo
echo "--- 4. graph-lane q='$Q' k=500 (raw union, uncapped-ish) ---"
LANE_BODY="$(curl -s "http://127.0.0.1:$PORT/v1/memory/workspace/graph-lane?q=$(printf '%s' "$Q" | sed 's/ /%20/g')&k=500")"
echo "$LANE_BODY" | head -c 4000
echo

python3 - "$CTX_BODY" "$LANE_BODY" <<'PYEOF'
import json, sys

ctx = json.loads(sys.argv[1])
lane = json.loads(sys.argv[2])

ctx_entities = set(e["name"] for e in ctx["entities"])
print(f"graph-context matched {len(ctx_entities)} entities: {sorted(ctx_entities)[:10]}{'...' if len(ctx_entities) > 10 else ''}")

items = lane["items"]
print(f"graph-lane returned {len(items)} items")

failures = 0

if not items:
    print("FAIL: graph-lane returned zero items for a query expected to match")
    failures += 1

for it in items:
    labelled = set(it["matched_entities"])
    if not labelled.issubset(ctx_entities):
        print(f"FAIL: item {it['key']} labelled with entities not in graph-context's matched set: {labelled - ctx_entities}")
        failures += 1
    if it["entity_count"] != len(it["matched_entities"]):
        print(f"FAIL: item {it['key']} entity_count={it['entity_count']} != len(matched_entities)={len(it['matched_entities'])}")
        failures += 1

counts = [it["entity_count"] for it in items]
if counts != sorted(counts, reverse=True):
    print(f"FAIL: items not ordered by entity_count descending: {counts}")
    failures += 1
else:
    print(f"OK: entity_count sequence is non-increasing: {counts[:20]}{'...' if len(counts) > 20 else ''}")

if failures == 0:
    print(f"OK: all {len(items)} items are attributable to graph-context's matched entity set, with correct entity_count")

sys.exit(1 if failures else 0)
PYEOF
if [ $? -ne 0 ]; then
  fail "entity-to-items python assertions failed (see output above)"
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
