#!/usr/bin/env bash
# spec-14 R2/R3 — the cron wrapper (deploy/cron/amem-consolidate-cron.sh)
# must PRESERVE the response body of a failed `consolidate` call (never
# delete it, R2) and must prune preserved bodies down to at most the last 10,
# oldest first (R3). Drives the REAL cron script against a STUB HTTP server
# on a spare port — never the live amem service or the live store (N4).
#
# Cases:
#   1. stub returns 500 + a body        -> a consolidate-error-*.body file
#                                           exists under $STATE_DIR, mode 600,
#                                           and the summary line names it.
#   2. stub returns 200 + a valid report (R2-CONTROL) -> NO new error body
#                                           file is created.
#   3. stub returns 500, 15 times (R3)  -> exactly 10 bodies remain, the 5
#                                           oldest removed, each prune logged.
#
# Usage: bash specs/checks/14-cron-keeps-error-body.sh
# Exit: 0 if every case passes, 1 otherwise.

set -uo pipefail
shopt -s nullglob

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
CRON_SCRIPT="$REPO/deploy/cron/amem-consolidate-cron.sh"
[ -f "$CRON_SCRIPT" ] || {
  echo "FAIL: cron script not found at $CRON_SCRIPT" >&2
  exit 1
}

FAILURES=0
fail() {
  echo "FAIL: $1" >&2
  FAILURES=$((FAILURES + 1))
}

# Fresh scratch dir for THIS run only, under _tmp/ (project convention: test
# workspaces never go in system /tmp). Created via mktemp -d, so everything
# under it is this run's own work product and may be freely written/removed.
mkdir -p "$REPO/_tmp"
WORK="$(mktemp -d "$REPO/_tmp/spec-14-checks.XXXXXX")" || {
  echo "FAIL: mktemp -d failed" >&2
  exit 1
}

SERVER_PID=""
cleanup() {
  if [ -n "$SERVER_PID" ] && kill -0 "$SERVER_PID" 2>/dev/null; then
    kill "$SERVER_PID" 2>/dev/null
    wait "$SERVER_PID" 2>/dev/null
  fi
}
trap cleanup EXIT

pick_port() {
  echo $((20000 + (RANDOM % 20000)))
}

PORT="$(pick_port)"
MODE_FILE="$WORK/mode"
echo 500 >"$MODE_FILE"

cat >"$WORK/stub_server.py" <<'PYEOF'
import http.server, sys, os, json

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def _respond(self, status, payload):
        body = json.dumps(payload).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path == "/v1/health":
            self._respond(200, {"status": "ok"})
        else:
            self.send_response(404)
            self.end_headers()

    def do_POST(self):
        mode = open(os.environ["STUB_MODE_FILE"]).read().strip()
        if mode == "500":
            self._respond(500, {"error": "stub: forced consolidate failure (spec-14 check)"})
        else:
            self._respond(200, {"live_items": 3, "memories_rescored": 1})

port = int(sys.argv[1])
http.server.HTTPServer(("127.0.0.1", port), Handler).serve_forever()
PYEOF

STUB_MODE_FILE="$MODE_FILE" python3 "$WORK/stub_server.py" "$PORT" &
SERVER_PID=$!

wait_for_health() {
  local tries=0
  while [ "$tries" -lt 100 ]; do
    curl -sf "http://127.0.0.1:$PORT/v1/health" >/dev/null 2>&1 && return 0
    sleep 0.1
    tries=$((tries + 1))
  done
  return 1
}

if ! wait_for_health; then
  echo "FAIL: stub server never became healthy on port $PORT" >&2
  exit 1
fi

run_cron() {
  local state_dir="$1"
  AMEM_STATE_DIR="$state_dir" \
    AMEM_URL="http://127.0.0.1:$PORT" \
    AMEM_CONSOLIDATE_OPTS='{"synthesise":false}' \
    AMEM_CONSOLIDATE_KEEP=4 \
    AMEM_CONSOLIDATE_ERROR_KEEP=10 \
    bash "$CRON_SCRIPT"
}

echo "=== case 1 (R2): stub returns 500 -> body must be preserved ==="
STATE_DIR="$WORK/state1"
mkdir -p "$STATE_DIR"
echo 500 >"$MODE_FILE"
run_cron "$STATE_DIR"
RC=$?
if [ "$RC" -eq 0 ]; then
  fail "case1: cron script exited 0 on a 500 (expected non-zero)"
fi
BODIES=("$STATE_DIR"/consolidate-error-*.body)
if [ ${#BODIES[@]} -eq 0 ]; then
  fail "case1: no consolidate-error-*.body file created under $STATE_DIR"
else
  BODY="${BODIES[0]}"
  echo "case1: preserved body at $BODY"
  if ! grep -q "stub: forced consolidate failure" "$BODY"; then
    fail "case1: preserved body does not contain the stub's error text"
  fi
  MODE_BITS="$(stat -c '%a' "$BODY" 2>/dev/null)"
  if [ "$MODE_BITS" != "600" ]; then
    fail "case1: preserved body mode is $MODE_BITS, expected 600"
  fi
  if ! grep -q "$(basename "$BODY")" "$STATE_DIR/consolidation-summary.log"; then
    fail "case1: summary log does not name the preserved body file"
  fi
fi

echo
echo "=== case 2 (R2-CONTROL): stub returns 200 -> no error body file ==="
BEFORE_COUNT=${#BODIES[@]}
echo 200 >"$MODE_FILE"
run_cron "$STATE_DIR"
RC=$?
if [ "$RC" -ne 0 ]; then
  fail "case2: cron script exited non-zero ($RC) on a 200"
fi
AFTER=("$STATE_DIR"/consolidate-error-*.body)
AFTER_COUNT=${#AFTER[@]}
if [ "$AFTER_COUNT" -ne "$BEFORE_COUNT" ]; then
  fail "case2: a 200 response changed the error-body count ($BEFORE_COUNT -> $AFTER_COUNT)"
fi

echo
echo "=== case 3 (R3): 15 failures -> exactly 10 bodies remain, 5 oldest pruned ==="
STATE_DIR3="$WORK/state3"
mkdir -p "$STATE_DIR3"
echo 500 >"$MODE_FILE"
FIRST_FILE=""
i=1
while [ "$i" -le 15 ]; do
  run_cron "$STATE_DIR3" >/dev/null 2>&1
  if [ "$i" -eq 1 ]; then
    FIRST_ARR=("$STATE_DIR3"/consolidate-error-*.body)
    if [ ${#FIRST_ARR[@]} -gt 0 ]; then
      FIRST_FILE="${FIRST_ARR[0]}"
    else
      fail "case3: iteration 1 created no consolidate-error-*.body file under $STATE_DIR3"
    fi
  fi
  sleep 0.05
  i=$((i + 1))
done
FINAL=("$STATE_DIR3"/consolidate-error-*.body)
COUNT3=${#FINAL[@]}
if [ "$COUNT3" -ne 10 ]; then
  fail "case3: expected exactly 10 preserved bodies, found $COUNT3"
fi
if [ -n "$FIRST_FILE" ] && [ -e "$FIRST_FILE" ]; then
  fail "case3: the oldest body ($FIRST_FILE) was not pruned"
fi
# The summary log is rotated (gzip) on EVERY run by the cron script itself,
# unconditionally — not just when large — so across 15 runs the plain-text
# file only holds the most recent generation; earlier "pruned" lines live in
# consolidation-summary.log.{1..4}.gz. `zcat -f` reads both transparently.
PRUNE_LOGGED="$(zcat -f "$STATE_DIR3"/consolidation-summary.log* 2>/dev/null | grep -c "pruned old error body" || true)"
PRUNE_LOGGED="${PRUNE_LOGGED:-0}"
if [ "$PRUNE_LOGGED" -ne 5 ]; then
  fail "case3: expected 5 'pruned old error body' summary lines, found $PRUNE_LOGGED"
fi

echo
if [ "$FAILURES" -eq 0 ]; then
  echo "ALL CASES PASS"
  exit 0
else
  echo "$FAILURES case(s) FAILED"
  exit 1
fi
