#!/usr/bin/env bash
# spec-22 — the hook's housekeeping rules must mean what they say.
#
# Drives the REAL hook, but at the REPO copy (deploy/hermes/agent-memory-pre.sh),
# not the live ~/.hermes/hooks/agent-memory-pre.sh -- spec-22's guardrail G2
# forbids deploying/writing live state in this pass, and the live file is
# left exactly as spec-15 verified it (its own check keeps targeting the
# live path unmodified). AGENT_MEMORY_HOUSEKEEPING_FIXTURE points the hook at
# the repo's captured fixture (specs/checks/22-hermes-background-prompt.txt)
# instead of its runtime default (a file next to the hook itself), exactly
# like AGENT_MEMORY_MAX_CTX already overrides MAX_CTX for spec-15's checks.
#
# Every subprocess runs with HOME redirected into a scratch dir under
# _tmp/, so the hook's own default paths (access log, gate dir, firing
# ledger, invocation trace -- all keyed off $HOME) never touch real state.
# The search/graph backend is a STUB HTTP server on a spare port, never the
# live amem service.
#
# Cases (TDD Contract):
#   real-prompt        (R1)   the captured fixture (both halves) -> NO
#                              injection; ledger says skipped=housekeeping
#   short-real         (R2)   "check pidag!", "foca-rec battery" -> injected
#   near-miss   (R2-CONTROL)  "review the conversation above and tell me
#                              what I missed" -> still injected
#   empty              (R2)   "" and "   " -> no injection; ledger says
#                              skipped=empty
#   ledger             (R3)   one skip + one injection, both recorded with
#                              their own reason; injection line keeps
#                              item_chars=/graph_chars=
#   injection-unchanged (N1)  a normal request -> item_chars ~600/item,
#                              graph_chars <=600 (spec-15's shape intact)
#
# Usage: bash specs/checks/22-hook-skip-rules.sh
# Exit: 0 if every case passes, 1 otherwise.

set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
HOOK="$REPO/deploy/hermes/agent-memory-pre.sh"
FIXTURE="$REPO/specs/checks/22-hermes-background-prompt.txt"
[ -f "$HOOK" ] || {
  echo "FAIL: hook not found at $HOOK" >&2
  exit 1
}
[ -f "$FIXTURE" ] || {
  echo "FAIL: fixture not found at $FIXTURE" >&2
  exit 1
}

FAILURES=0
fail() {
  echo "FAIL: $1" >&2
  FAILURES=$((FAILURES + 1))
}

mkdir -p "$REPO/_tmp"
WORK="$(mktemp -d "$REPO/_tmp/spec-22-checks.XXXXXX")" || {
  echo "FAIL: mktemp -d failed" >&2
  exit 1
}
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

pick_port() {
  echo $((21000 + (RANDOM % 19000)))
}

PORT="$(pick_port)"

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

    def _bump(self, name):
        path = os.path.join(WORK, name)
        try:
            n = int((read_file(path, "0") or "0").strip())
        except ValueError:
            n = 0
        with open(path, "w") as f:
            f.write(str(n + 1))

    def do_GET(self):
        path = urlparse(self.path).path
        if path == "/v1/health":
            self._respond(200, b'{"status":"ok"}')
            return
        if path == "/v1/memory/workspace/search":
            self._bump("search_count")
            status = int((read_file(os.path.join(WORK, "search_status"), "200") or "200").strip())
            body = read_file(os.path.join(WORK, "search_body"), '{"results":[]}')
            self._respond(status, body.encode())
            return
        if path == "/v1/memory/workspace/graph-context":
            self._bump("graph_count")
            status = int((read_file(os.path.join(WORK, "graph_status"), "200") or "200").strip())
            body = read_file(os.path.join(WORK, "graph_body"), '{"graph":"empty","entities":[],"relations":[]}')
            self._respond(status, body.encode())
            return
        self.send_response(404)
        self.end_headers()

port = int(sys.argv[1])
http.server.HTTPServer(("127.0.0.1", port), Handler).serve_forever()
PYEOF

STUB_WORK="$WORK" python3 "$WORK/stub_server.py" "$PORT" &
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

# --- helpers -----------------------------------------------------------------

make_lorem() {
  # n chars of real word-separated text.
  local n="$1"
  local base="the quick brown fox jumps over the lazy dog while the team debated the architecture and decided to revisit the plan before the next sprint review meeting concluded with clear next steps for everyone involved "
  local s=""
  while [ "${#s}" -lt "$n" ]; do
    s="${s}${base}"
  done
  printf '%s' "${s:0:$n}"
}

write_search_body() {
  # write_search_body <content> <key>
  local content="$1" key="$2"
  jq -n --arg k "$key" --arg c "$content" \
    '{results:[{key:$k, content:$c, metadata:{}}]}' \
    >"$WORK/search_body"
}

write_empty_graph_body() {
  printf '%s' '{"graph":"empty","entities":[],"relations":[]}' >"$WORK/graph_body"
}

normalize_raw() {  # trim only: keep the suffix byte-exact (it is compared case-insensitively downstream)
  local t="$1"
  t="${t#"${t%%[![:space:]]*}"}"
  printf '%s' "${t%"${t##*[![:space:]]}"}"
}

reset_stub() {
  echo 200 >"$WORK/search_status"
  echo 200 >"$WORK/graph_status"
  rm -f "$WORK/search_count" "$WORK/graph_count"
  write_search_body "a normal finding with enough content to be useful" "finding-real"
  write_empty_graph_body
}

run_hook() {
  # run_hook <user_message>
  local msg="$1"
  local payload
  payload="$(jq -n --arg m "$msg" '{hook_event_name:"pre_llm_call", extra:{user_message:$m, task_id:"spec22-check", turn_id:"t1", is_first_turn:"true"}}')"
  printf '%s' "$payload" | env -i HOME="$FAKE_HOME" PATH="$PATH" \
    AGENT_MEMORY_URL="http://127.0.0.1:$PORT" \
    AGENT_MEMORY_HOUSEKEEPING_FIXTURE="$FIXTURE" \
    bash "$HOOK"
}

count_of() {
  cat "$WORK/$1" 2>/dev/null || echo 0
}

last_access_line() {
  tail -n1 "$FAKE_HOME/.hermes/state/amem-access.log" 2>/dev/null
}

# --- fixture: the prompts, AND the suffix Hermes appends before sending -----------------
# THE POINT OF THIS CASE (spec-22 re-review, 2026-09-28): the earlier version of this check fed the
# SOURCE CONSTANTS, so it passed while the live path injected -- because Hermes appends a fixed
# tool-restriction sentence to every review prompt before sending it (background_review.py:1540-1545),
# and the matcher used exact equality. A check's input must be the message the live path DELIVERS.
FIXTURE_CONTENT="$(cat "$FIXTURE")"
case "$FIXTURE_CONTENT" in
  *"===PROMPT==="*) : ;;
  *) fail "fixture: expected the delimiter ===PROMPT=== in $FIXTURE, found none" ;;
esac
case "$FIXTURE_CONTENT" in
  *"===SUFFIX==="*) : ;;
  *) fail "fixture: expected the delimiter ===SUFFIX=== (Hermes' appended tool-restriction sentence)" ;;
esac
SUFFIX="$(normalize_raw "${FIXTURE_CONTENT##*===SUFFIX===}")"
BODY="${FIXTURE_CONTENT%%===SUFFIX===*}"
PROMPTS=()
_rem="$BODY"
while :; do
  case "$_rem" in
    *"===PROMPT==="*) PROMPTS+=("${_rem%%===PROMPT===*}"); _rem="${_rem#*===PROMPT===}" ;;
    *) PROMPTS+=("$_rem"); break ;;
  esac
done
PROMPT_COUNT=0
for p in "${PROMPTS[@]}"; do [ -n "$(printf '%s' "$p" | tr -d '[:space:]')" ] && PROMPT_COUNT=$((PROMPT_COUNT+1)); done
[ "$PROMPT_COUNT" -ge 3 ] || fail "fixture: expected the three review prompts (skill, memory, combined), found $PROMPT_COUNT"

echo "=== case real-prompt (R1): the message Hermes DELIVERS (prompt + its appended suffix) -> NO injection ==="
n=0
for prompt in "${PROMPTS[@]}"; do
  [ -z "$(printf '%s' "$prompt" | tr -d '[:space:]')" ] && continue
  n=$((n+1))
  # the form Hermes actually sends: the prompt, a blank line, then the tool-restriction sentence
  delivered="$(printf '%s\n\n%s' "$(printf '%s' "$prompt" | sed -e 's/[[:space:]]*$//')" "$SUFFIX")"
  reset_stub
  rm -f "$FAKE_HOME/.hermes/state/amem-access.log"
  OUT="$(run_hook "$delivered")"
  if [ -n "$OUT" ]; then
    fail "real-prompt #$n: expected empty stdout for the delivered message, got: $OUT"
  fi
  SC="$(count_of search_count)"
  if [ "$SC" -ne 0 ]; then
    fail "real-prompt #$n: search stub hit ($SC times), expected zero"
  fi
  LOGLINE="$(last_access_line)"
  case "$LOGLINE" in
    *"skipped=housekeeping"*) : ;;
    *) fail "real-prompt #$n: access log line missing skipped=housekeeping: $LOGLINE" ;;
  esac
done

echo "=== case real-prompt-bare (R1): the same prompts with NO suffix (a future Hermes build) -> NO injection ==="
n=0
for prompt in "${PROMPTS[@]}"; do
  [ -z "$(printf '%s' "$prompt" | tr -d '[:space:]')" ] && continue
  n=$((n+1))
  reset_stub
  rm -f "$FAKE_HOME/.hermes/state/amem-access.log"
  OUT="$(run_hook "$prompt")"
  [ -n "$OUT" ] && fail "real-prompt-bare #$n: expected empty stdout, got: $OUT"
  SC="$(count_of search_count)"
  [ "$SC" -ne 0 ] && fail "real-prompt-bare #$n: search stub hit ($SC times), expected zero"
done

echo
echo "=== case short-real (R2): short messages with content -> injected ==="
reset_stub
for msg in "check pidag!" "foca-rec battery"; do
  rm -f "$WORK/search_count" "$WORK/graph_count"
  OUT="$(run_hook "$msg")"
  if [ -z "$OUT" ]; then
    fail "short-real: '$msg' produced no output (should have been injected)"
  fi
  SC="$(count_of search_count)"
  if [ "$SC" -eq 0 ]; then
    fail "short-real: '$msg' never hit the search stub"
  fi
done

echo
echo "=== case near-miss (R2-CONTROL): must still be injected ==="
reset_stub
NEAR_MISS="review the conversation above and tell me what I missed"
OUT="$(run_hook "$NEAR_MISS")"
if [ -z "$OUT" ]; then
  fail "near-miss: '$NEAR_MISS' was swallowed by the housekeeping matcher (over-application bug)"
else
  CTX_TEXT="$(printf '%s' "$OUT" | jq -r '.context // empty')"
  if [ -z "$CTX_TEXT" ]; then
    fail "near-miss: output had no usable .context: $OUT"
  fi
fi
SC="$(count_of search_count)"
if [ "$SC" -eq 0 ]; then
  fail "near-miss: search stub was never hit for a real request"
fi

echo
echo "=== case empty (R2): '' and '   ' -> no injection, skipped=empty ==="
reset_stub
for msg in "" "   "; do
  rm -f "$WORK/search_count" "$WORK/graph_count"
  rm -f "$FAKE_HOME/.hermes/state/amem-access.log"
  OUT="$(run_hook "$msg")"
  if [ -n "$OUT" ]; then
    fail "empty: message '$msg' produced output (expected empty stdout): $OUT"
  fi
  SC="$(count_of search_count)"; GC="$(count_of graph_count)"
  if [ "$SC" -ne 0 ] || [ "$GC" -ne 0 ]; then
    fail "empty: message '$msg' hit the stub (search=$SC graph=$GC), expected zero calls"
  fi
  LOGLINE="$(last_access_line)"
  case "$LOGLINE" in
    *"skipped=empty"*) : ;;
    *) fail "empty: message '$msg' access log line missing skipped=empty: $LOGLINE" ;;
  esac
done

echo
echo "=== case ledger (R3): one skip + one injection, each recorded with its reason ==="
reset_stub
rm -f "$FAKE_HOME/.hermes/state/amem-access.log"
run_hook "pong" >/dev/null   # skip: housekeeping (short literal form, stays as-is)
SKIP_LINE="$(last_access_line)"
case "$SKIP_LINE" in
  *"skipped=housekeeping"*) : ;;
  *) fail "ledger: skip line missing skipped=housekeeping: $SKIP_LINE" ;;
esac
write_search_body "a real finding with real content about the decision that was made" "finding-ledger"
OUT="$(run_hook "what did the team decide about the release process")"
if [ -z "$OUT" ]; then
  fail "ledger: injection call produced no output"
fi
INJECT_LINE="$(last_access_line)"
case "$INJECT_LINE" in
  *item_chars=*graph_chars=*) : ;;
  *) fail "ledger: injection line missing item_chars=/graph_chars=: $INJECT_LINE" ;;
esac
case "$INJECT_LINE" in
  *"skipped="*) fail "ledger: injection line unexpectedly carries skipped=: $INJECT_LINE" ;;
esac

echo
echo "=== case injection-unchanged (N1): normal request keeps spec-15's shape ==="
reset_stub
LONG_CONTENT="$(make_lorem 2000)"
write_search_body "$LONG_CONTENT" "finding-long"
rm -f "$FAKE_HOME/.hermes/state/amem-access.log"
OUT="$(run_hook "what did we decide about the architecture review process")"
if [ -z "$OUT" ]; then
  fail "injection-unchanged: hook produced no output for a real query"
else
  LOGLINE="$(last_access_line)"
  IC="$(printf '%s' "$LOGLINE" | grep -oE 'item_chars=[0-9]+' | cut -d= -f2)"
  GC="$(printf '%s' "$LOGLINE" | grep -oE 'graph_chars=[0-9]+' | cut -d= -f2)"
  # item_chars is len(RESULTS): the rendered "  - <key>: <snippet>" line, not
  # just the snippet -- so it runs a little over the 600-char ITEM_CHARS
  # snippet cap once the key/prefix overhead is included ("≈600/item" per the
  # spec's own TDD contract wording, not an exact cap).
  if [ -z "$IC" ]; then
    fail "injection-unchanged: no item_chars= in access log line: $LOGLINE"
  elif [ "$IC" -gt 650 ]; then
    fail "injection-unchanged: item_chars=$IC, expected ~600 (+key/prefix overhead, spec-15's ITEM_CHARS=600 snippet cap)"
  fi
  if [ -z "$GC" ]; then
    fail "injection-unchanged: no graph_chars= in access log line: $LOGLINE"
  elif [ "$GC" -gt 600 ]; then
    fail "injection-unchanged: graph_chars=$GC, expected <=600 (GRAPH_CHARS cap, spec-15)"
  fi
fi

echo
if [ "$FAILURES" -eq 0 ]; then
  echo "ALL CASES PASS"
  exit 0
else
  echo "$FAILURES case(s) FAILED"
  exit 1
fi
