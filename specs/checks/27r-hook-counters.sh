#!/usr/bin/env bash
# spec-27 R6 — the repo hook's access-log counters on the /graph-lane path are
# REAL, and the relations reach the injected block. A harness + proof: the
# counters were fixed by C139 (commit 0d5b255) and no test drove the hook to
# assert them.
#
# Drives the REPO copy of the hook (deploy/hermes/agent-memory-pre.sh — never
# ~/.hermes/hooks/) against a STUB HTTP server on a spare port, with HOME
# redirected into a scratch dir under _tmp/, so no real service, access log,
# gate dir or ledger is ever touched.
#
# Where the numbers come from (C139): N_ENTS = distinct matched_entities
# across the /graph-lane items; N_RELS = relations of an ALWAYS-fetched
# /graph-context call. The hook does not pass relations= to /graph-lane, so
# reading N_RELS from the lane's own `relations` would always give 0r while
# relations are still displayed — the defect C139 closed. Case 1 therefore
# keeps `relations: []` in the lane body and 3 relations in graph-context.
#
# Cases:
#   lane        (R6)          lane: 2 items, matched_entities {X, Y};
#                             graph-context: 3 relations
#                             -> access log `graph=2e/3r`; the injected text
#                             carries 3 `- relation:` lines (after the items,
#                             under `relations among the above:`)
#   entity-only (R6-CONTROL)  lane: 2 items; graph-context: no relations
#                             -> `graph=2e/0r`, NOT `graph=0e/0r` (the dead
#                             counter defect); no `- relation:` lines
#   fail-open   (R6-FAILOPEN) lane 500 -> the hook exits 0, emits valid JSON,
#                             and the graph-context fallback still counts and
#                             renders; lane 500 + graph-context 500 -> exits
#                             0, valid JSON, no graph block, no error text
#
# HOOK_UNDER_TEST overrides the hook path: used only to prove the harness
# FAILS against a hook whose lane counter is dead (see the spec's evidence).
#
# Usage: bash specs/checks/27r-hook-counters.sh
# Exit: 0 if every case passes, 1 otherwise.

set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
HOOK="${HOOK_UNDER_TEST:-$REPO/deploy/hermes/agent-memory-pre.sh}"
[ -f "$HOOK" ] || {
  echo "FAIL: hook not found at $HOOK" >&2
  exit 1
}
echo "hook under test: $HOOK"

FAILURES=0
fail() {
  echo "FAIL: $1" >&2
  FAILURES=$((FAILURES + 1))
}

mkdir -p "$REPO/_tmp"
WORK="$(mktemp -d "$REPO/_tmp/spec-27-hook-counters.XXXXXX")" || {
  echo "FAIL: mktemp -d failed" >&2
  exit 1
}
if [ -z "$WORK" ] || [ ! -d "$WORK" ]; then
  echo "FATAL: mktemp -d did not produce a directory" >&2
  exit 1
fi
FAKE_HOME="$WORK/home"
mkdir -p "$FAKE_HOME"

SERVER_PID=""
cleanup() {
  if [ -n "$SERVER_PID" ] && kill -0 "$SERVER_PID" 2>/dev/null; then
    kill "$SERVER_PID" 2>/dev/null
    wait "$SERVER_PID" 2>/dev/null
  fi
}
trap cleanup EXIT

PORT=$((20000 + (RANDOM % 20000)))

cat >"$WORK/stub_server.py" <<'PYEOF'
import http.server, sys, os
from urllib.parse import urlparse

WORK = os.environ["STUB_WORK"]

def read_file(path, default=""):
    try:
        with open(path) as f:
            return f.read()
    except FileNotFoundError:
        return default

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def _respond(self, status, body_bytes):
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body_bytes)))
        self.end_headers()
        self.wfile.write(body_bytes)

    def _serve(self, name):
        status = int((read_file(os.path.join(WORK, name + "_status"), "200") or "200").strip())
        body = read_file(os.path.join(WORK, name + "_body"), "{}")
        self._respond(status, body.encode())

    def do_GET(self):
        path = urlparse(self.path).path
        if path == "/v1/health":
            self._respond(200, b'{"status":"ok"}')
        elif path == "/v1/memory/workspace/search":
            self._serve("search")
        elif path == "/v1/memory/workspace/graph-lane":
            self._serve("lane")
        elif path == "/v1/memory/workspace/graph-context":
            self._serve("context")
        else:
            self.send_response(404)
            self.end_headers()

http.server.HTTPServer(("127.0.0.1", int(sys.argv[1])), Handler).serve_forever()
PYEOF

STUB_WORK="$WORK" python3 "$WORK/stub_server.py" "$PORT" &
SERVER_PID=$!

tries=0
until curl -sf "http://127.0.0.1:$PORT/v1/health" >/dev/null 2>&1; do
  tries=$((tries + 1))
  if [ "$tries" -ge 100 ]; then
    echo "FAIL: stub server never became healthy on port $PORT" >&2
    exit 1
  fi
  sleep 0.1
done

# --- fixtures ----------------------------------------------------------------

write_search_body() {
  jq -n '{results:[{key:"base-item", content:"the base search result the lane must not repeat", metadata:{}}]}' \
    >"$WORK/search_body"
}

write_lane_body() {
  jq -n '{lane:"ok", relations:[], stats:{}, items:[
    {key:"lane/x", content:"lane item about X and nothing else", matched_entities:["X"]},
    {key:"lane/y", content:"lane item about Y and nothing else", matched_entities:["X","Y"]}
  ]}' >"$WORK/lane_body"
}

write_context_body() {  # write_context_body <n_relations>
  jq -n --argjson n "$1" '{graph:"ok",
    entities:[{type:"CONCEPT", name:"X", description:"entity x"},
              {type:"CONCEPT", name:"Y", description:"entity y"}],
    relations:[range(0;$n) | {source:"x", target:"y", description:("relation number " + (. | tostring) + " between x and y"), strength:0.8}]}' \
    >"$WORK/context_body"
}

reset_stub() {
  echo 200 >"$WORK/search_status"
  echo 200 >"$WORK/lane_status"
  echo 200 >"$WORK/context_status"
  write_search_body
  write_lane_body
  write_context_body 3
  rm -f "$FAKE_HOME/.hermes/state/amem-access.log"
}

HOOK_RC=0
run_hook() {  # run_hook <user_message>
  local payload
  payload="$(jq -n --arg m "$1" '{hook_event_name:"pre_llm_call", extra:{user_message:$m, task_id:"spec27-check", turn_id:"t1", is_first_turn:"true"}}')"
  printf '%s' "$payload" | env -i HOME="$FAKE_HOME" PATH="$PATH" \
    AGENT_MEMORY_URL="http://127.0.0.1:$PORT" bash "$HOOK"
}

last_log_line() {
  tail -n1 "$FAKE_HOME/.hermes/state/amem-access.log" 2>/dev/null
}

QUERY_MSG="how does the relation between x and y work"

echo "=== case lane (R6): 2 items {X,Y} + 3 relations -> graph=2e/3r, 3 relation lines ==="
reset_stub
OUT="$(run_hook "$QUERY_MSG")"; HOOK_RC=$?
LOGLINE="$(last_log_line)"
echo "log: $LOGLINE"
[ "$HOOK_RC" -eq 0 ] || fail "lane: hook exited $HOOK_RC"
case "$LOGLINE" in
  *"graph=2e/3r"*) : ;;
  *) fail "lane: expected graph=2e/3r in the access log line: $LOGLINE" ;;
esac
CTX_TEXT="$(printf '%s' "$OUT" | jq -r '.context // empty')"
[ -n "$CTX_TEXT" ] || fail "lane: no .context in output: $OUT"
NREL="$(printf '%s\n' "$CTX_TEXT" | grep -c -- '- relation: ')"
[ "$NREL" -eq 3 ] || fail "lane: expected 3 '- relation:' lines, found $NREL"
printf '%s' "$CTX_TEXT" | grep -qF 'lane/x' || fail "lane: lane item lane/x missing from the injected text"
printf '%s' "$CTX_TEXT" | grep -qF 'lane/y' || fail "lane: lane item lane/y missing from the injected text"

echo
echo "=== case entity-only (R6-CONTROL): 2 items, no relations -> graph=2e/0r, NOT 0e/0r ==="
reset_stub
write_context_body 0
OUT="$(run_hook "$QUERY_MSG")"; HOOK_RC=$?
LOGLINE="$(last_log_line)"
echo "log: $LOGLINE"
[ "$HOOK_RC" -eq 0 ] || fail "entity-only: hook exited $HOOK_RC"
case "$LOGLINE" in
  *"graph=0e/0r"*) fail "entity-only: log reads graph=0e/0r — the dead-counter defect (C139): $LOGLINE" ;;
  *"graph=2e/0r"*) : ;;
  *) fail "entity-only: expected graph=2e/0r in the access log line: $LOGLINE" ;;
esac
CTX_TEXT="$(printf '%s' "$OUT" | jq -r '.context // empty')"
printf '%s' "$CTX_TEXT" | grep -qF 'lane/x' || fail "entity-only: lane item lane/x missing from the injected text"
if printf '%s\n' "$CTX_TEXT" | grep -q -- '- relation: '; then
  fail "entity-only: a '- relation:' line was rendered with zero relations"
fi

echo
echo "=== case fail-open (R6-FAILOPEN a): /graph-lane 500 -> exit 0, valid JSON, fallback still counts ==="
reset_stub
echo 500 >"$WORK/lane_status"
OUT="$(run_hook "$QUERY_MSG")"; HOOK_RC=$?
LOGLINE="$(last_log_line)"
echo "log: $LOGLINE"
[ "$HOOK_RC" -eq 0 ] || fail "fail-open a: hook exited $HOOK_RC"
printf '%s' "$OUT" | jq -e '.context' >/dev/null 2>&1 || fail "fail-open a: output is not valid {\"context\":...} JSON: $OUT"
case "$LOGLINE" in
  *"graph=2e/3r"*) : ;;
  *) fail "fail-open a: fallback path should log graph=2e/3r: $LOGLINE" ;;
esac
CTX_TEXT="$(printf '%s' "$OUT" | jq -r '.context // empty')"
printf '%s' "$CTX_TEXT" | grep -qF 'lane/x' && fail "fail-open a: lane item present although /graph-lane returned 500"

echo
echo "=== case fail-open (R6-FAILOPEN b): /graph-lane 500 AND /graph-context 500 -> exit 0, no graph block ==="
reset_stub
echo 500 >"$WORK/lane_status"
echo 500 >"$WORK/context_status"
OUT="$(run_hook "$QUERY_MSG")"; HOOK_RC=$?
LOGLINE="$(last_log_line)"
echo "log: $LOGLINE"
[ "$HOOK_RC" -eq 0 ] || fail "fail-open b: hook exited $HOOK_RC"
printf '%s' "$OUT" | jq -e '.context' >/dev/null 2>&1 || fail "fail-open b: output is not valid {\"context\":...} JSON: $OUT"
CTX_TEXT="$(printf '%s' "$OUT" | jq -r '.context // empty')"
case "$CTX_TEXT" in
  *"graph lane"*|*"entity-graph context"*|*"- relation: "*) fail "fail-open b: a graph block was injected although both graph routes returned 500" ;;
esac
case "$CTX_TEXT" in
  *"base-item"*) : ;;
  *) fail "fail-open b: the base search items were lost: $CTX_TEXT" ;;
esac
case "$LOGLINE" in
  *"graph=0e/0r"*) : ;;
  *) fail "fail-open b: expected graph=0e/0r (honestly nothing from the graph): $LOGLINE" ;;
esac

echo
echo "scratch dir left in place: $WORK"
if [ "$FAILURES" -eq 0 ]; then
  echo "ALL CASES PASSED"
  exit 0
fi
echo "$FAILURES FAILURE(S)" >&2
exit 1
