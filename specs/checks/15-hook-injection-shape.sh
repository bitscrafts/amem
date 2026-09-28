#!/usr/bin/env bash
# spec-15 — the injected block must carry memories, not headlines.
#
# Drives the REAL hook (~/.hermes/hooks/agent-memory-pre.sh) against a STUB
# HTTP server on a spare port -- never the live amem service (G6). Every
# subprocess runs with HOME redirected into a scratch dir under _tmp/, so
# none of the hook's own default paths (access log, gate dir, firing ledger,
# invocation trace -- all of which key off $HOME) ever touch real state.
#
# Cases (TDD Contract):
#   item-length    (R1)         a 2000-char item -> rendered <=600 chars,
#                                word-boundary truncated, ends with "…"
#   short-item     (R1-CONTROL) a 200-char item -> rendered in full, no "…"
#                                (also carries date/kind metadata, R4)
#   graph-cap      (R2)         a 5000-char graph block, MAX_CTX=2000 ->
#                                graph_chars <=500, item content untouched
#   housekeeping   (R3)         6 allowlisted messages -> EMPTY stdout, zero
#                                stub requests; 6 real work prompts -> injected
#   near-miss      (R3-CONTROL) "review the conversation above and tell me
#                                what I missed" -> MUST still be injected
#   log-split      (R5)         one injected access -> access log line has
#                                item_chars=/graph_chars=/chars= that sum
#   error-500      (fail-open)  search always 500 -> EMPTY stdout, no error
#                                text (Error handling expectations)
#
# Usage: bash specs/checks/15-hook-injection-shape.sh
# Exit: 0 if every case passes, 1 otherwise.

set -uo pipefail
shopt -s nullglob

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
HOOK="${HOME:-/root}/.hermes/hooks/agent-memory-pre.sh"
[ -f "$HOOK" ] || {
  echo "FAIL: hook not found at $HOOK" >&2
  exit 1
}

FAILURES=0
fail() {
  echo "FAIL: $1" >&2
  FAILURES=$((FAILURES + 1))
}

mkdir -p "$REPO/_tmp"
WORK="$(mktemp -d "$REPO/_tmp/spec-15-checks.XXXXXX")" || {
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
  echo $((20000 + (RANDOM % 20000)))
}

PORT="$(pick_port)"

cat >"$WORK/stub_server.py" <<'PYEOF'
import http.server, sys, os, json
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
  # make_lorem <n> -- n chars of real word-separated text (never a single
  # unbroken token), so word-boundary truncation always has somewhere to cut.
  local n="$1"
  local base="the quick brown fox jumps over the lazy dog while the team debated the architecture and decided to revisit the plan before the next sprint review meeting concluded with clear next steps for everyone involved "
  local s=""
  while [ "${#s}" -lt "$n" ]; do
    s="${s}${base}"
  done
  printf '%s' "${s:0:$n}"
}

write_search_body() {
  # write_search_body <content> <key> <with_metadata: yes|no>
  local content="$1" key="$2" meta="$3"
  if [ "$meta" = "yes" ]; then
    jq -n --arg k "$key" --arg c "$content" \
      '{results:[{key:$k, content:$c, metadata:{timestamp:"2026-09-20T10:00:00Z", tags:["type:decision"]}}]}' \
      >"$WORK/search_body"
  else
    jq -n --arg k "$key" --arg c "$content" \
      '{results:[{key:$k, content:$c, metadata:{}}]}' \
      >"$WORK/search_body"
  fi
}

write_empty_graph_body() {
  printf '%s' '{"graph":"empty","entities":[],"relations":[]}' >"$WORK/graph_body"
}

write_small_graph_body() {
  jq -n '{graph:"ok", entities:[{type:"CONCEPT", name:"Concept Graph", description:"a small graph fixture for spec-15 log-split"}], relations:[]}' \
    >"$WORK/graph_body"
}

write_big_graph_body() {
  # ~50 entities, each with a 120-char description -> well over 5000 raw chars.
  jq -n '{
    graph: "ok",
    entities: [range(0;50) | {
      type: "CONCEPT",
      name: ("Entity" + (. | tostring)),
      description: ("desc " + (. | tostring) + " " + ("x" * 120))
    }],
    relations: []
  }' >"$WORK/graph_body"
}

reset_stub() {
  echo 200 >"$WORK/search_status"
  echo 200 >"$WORK/graph_status"
  rm -f "$WORK/search_count" "$WORK/graph_count"
  write_search_body "default content" "default-item" "no"
  write_empty_graph_body
}

run_hook() {
  # run_hook <user_message> [ENV_ASSIGN...]
  local msg="$1"; shift
  local payload
  payload="$(jq -n --arg m "$msg" '{hook_event_name:"pre_llm_call", extra:{user_message:$m, task_id:"spec15-check", turn_id:"t1", is_first_turn:"true"}}')"
  printf '%s' "$payload" | env -i HOME="$FAKE_HOME" PATH="$PATH" \
    AGENT_MEMORY_URL="http://127.0.0.1:$PORT" \
    "$@" bash "$HOOK"
}

count_of() {
  cat "$WORK/$1" 2>/dev/null || echo 0
}

echo "=== case item-length (R1): 2000-char item -> <=600 chars, word boundary, … ==="
reset_stub
LONG_CONTENT="$(make_lorem 2000)"
write_search_body "$LONG_CONTENT" "finding-long" "no"
OUT="$(run_hook "what did we decide about the architecture review process")"
if [ -z "$OUT" ]; then
  fail "item-length: hook produced no output for a real query"
else
  CTX_TEXT="$(printf '%s' "$OUT" | jq -r '.context // empty')"
  if [ -z "$CTX_TEXT" ]; then
    fail "item-length: no .context in output: $OUT"
  else
    ITEM_LINE="$(printf '%s' "$CTX_TEXT" | grep -F 'finding-long' | head -n1)"
    if [ -z "$ITEM_LINE" ]; then
      fail "item-length: item key 'finding-long' not present in context: $CTX_TEXT"
    else
      SNIPPET="${ITEM_LINE#*: }"
      SNIPLEN="$(printf '%s' "$SNIPPET" | wc -m)"
      if [ "$SNIPLEN" -gt 600 ]; then
        fail "item-length: rendered snippet is $SNIPLEN chars, expected <=600"
      fi
      case "$SNIPPET" in
        *…) : ;;
        *) fail "item-length: snippet does not end with an ellipsis: $SNIPPET" ;;
      esac
      TRIMMED="${SNIPPET%…}"
      TRIMLEN="${#TRIMMED}"
      NEXTCHAR="${LONG_CONTENT:$TRIMLEN:1}"
      if [ "${TRIMMED}" != "${LONG_CONTENT:0:$TRIMLEN}" ]; then
        fail "item-length: trimmed snippet is not a prefix of the stored content"
      elif [ -n "$NEXTCHAR" ] && [ "$NEXTCHAR" != " " ]; then
        fail "item-length: truncation did not land on a word boundary (next char: '$NEXTCHAR')"
      fi
    fi
  fi
fi

echo
echo "=== case short-item (R1-CONTROL, +R4): 200-char item -> rendered in full, no … ==="
reset_stub
SHORT_CONTENT="$(make_lorem 200)"
write_search_body "$SHORT_CONTENT" "finding-short" "yes"
OUT="$(run_hook "what did we decide about the release timeline")"
if [ -z "$OUT" ]; then
  fail "short-item: hook produced no output for a real query"
else
  CTX_TEXT="$(printf '%s' "$OUT" | jq -r '.context // empty')"
  ITEM_LINE="$(printf '%s' "$CTX_TEXT" | grep -F 'finding-short' | head -n1)"
  if [ -z "$ITEM_LINE" ]; then
    fail "short-item: item key 'finding-short' not present in context: $CTX_TEXT"
  else
    case "$ITEM_LINE" in
      *…*) fail "short-item: a 200-char item (< ITEM_CHARS) was truncated: $ITEM_LINE" ;;
    esac
    case "$ITEM_LINE" in
      *"$SHORT_CONTENT"*) : ;;
      *) fail "short-item: full stored content not present verbatim: $ITEM_LINE" ;;
    esac
    case "$ITEM_LINE" in
      *"2026-09-20"*type:decision*) : ;;
      *) fail "short-item (R4): date/kind metadata not visible in item line: $ITEM_LINE" ;;
    esac
  fi
fi

echo
echo "=== case graph-cap (R2): 5000-char graph block, MAX_CTX=2000 -> graph_chars<=500 ==="
reset_stub
ITEM_CONTENT="short item content that must survive untouched"
write_search_body "$ITEM_CONTENT" "finding-cap" "no"
write_big_graph_body
rm -f "$FAKE_HOME/.hermes/state/amem-access.log"
OUT="$(run_hook "what does the graph say about the concept lane" AGENT_MEMORY_MAX_CTX=2000)"
if [ -z "$OUT" ]; then
  fail "graph-cap: hook produced no output"
else
  CTX_TEXT="$(printf '%s' "$OUT" | jq -r '.context // empty')"
  case "$CTX_TEXT" in
    *"$ITEM_CONTENT"*) : ;;
    *) fail "graph-cap: item content was altered/truncated even though it is well under ITEM_CHARS: $CTX_TEXT" ;;
  esac
  LOGLINE="$(tail -n1 "$FAKE_HOME/.hermes/state/amem-access.log" 2>/dev/null)"
  GCHARS="$(printf '%s' "$LOGLINE" | grep -oE 'graph_chars=[0-9]+' | cut -d= -f2)"
  if [ -z "$GCHARS" ]; then
    fail "graph-cap: no graph_chars= field in access log line: $LOGLINE"
  elif [ "$GCHARS" -gt 500 ]; then
    fail "graph-cap: graph_chars=$GCHARS, expected <=500 (MAX_CTX=2000 -> MAX_CTX/4=500)"
  fi
fi

echo
echo "=== case housekeeping (R3): 6 allowlisted -> EMPTY stdout + zero stub requests ==="
reset_stub
write_search_body "a normal finding with enough content to be useful" "finding-real" "no"
# The allowlisted messages below are the literal patterns from R3.
HOUSEKEEPING_MSGS=(
  "review the conversation above"   # background_review.py memory-review prompt opener
  "update the skill library"        # background_review.py skill-review prompt opener
  "say only ok"                     # liveness/smoke-test phrase
  "pong"                            # liveness probe reply
  ""                                 # empty message
  "ledger-check"                    # literal test session id
)
for msg in "${HOUSEKEEPING_MSGS[@]}"; do
  rm -f "$WORK/search_count" "$WORK/graph_count"
  OUT="$(run_hook "$msg")"
  if [ -n "$OUT" ]; then
    fail "housekeeping: message '$msg' produced output (expected empty stdout): $OUT"
  fi
  SC="$(count_of search_count)"; GC="$(count_of graph_count)"
  if [ "$SC" -ne 0 ] || [ "$GC" -ne 0 ]; then
    fail "housekeeping: message '$msg' hit the stub (search=$SC graph=$GC), expected zero calls"
  fi
done

# 6 REAL work prompts, copied verbatim from ~/.hermes/state.db (role='user'
# messages, `sqlite3 ~/.hermes/state.db "SELECT content FROM messages WHERE
# role='user' ..."` run 2026-09-28) -- actual things asked of Hermes in this
# project. R3 must NOT swallow any of these.
REAL_MSGS=(
  "what did we decide about the entity graph lane?"             # state.db: real amem question
  "i am seeing chinese chars on the terminal"                   # state.db: real bug report
  "lets standartize the spec running phase"                     # state.db: real planning request
  "check specs on existing projects for ideas!"                 # state.db: real request
  "we need to see amem working to improve our everyday life!"   # state.db: real request
  "make it build a detailed report"                             # state.db: real request
)
for msg in "${REAL_MSGS[@]}"; do
  rm -f "$WORK/search_count" "$WORK/graph_count"
  OUT="$(run_hook "$msg")"
  if [ -z "$OUT" ]; then
    fail "housekeeping (real prompt): '$msg' produced no output (should have been injected)"
  fi
  SC="$(count_of search_count)"
  if [ "$SC" -eq 0 ]; then
    fail "housekeeping (real prompt): '$msg' never hit the search stub"
  fi
done

echo
echo "=== case near-miss (R3-CONTROL): must still be injected ==="
rm -f "$WORK/search_count" "$WORK/graph_count"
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
echo "=== case log-split (R5): access log carries item_chars=/graph_chars= that sum ==="
reset_stub
write_search_body "a real finding with real content about the decision that was made" "finding-split" "no"
write_small_graph_body
rm -f "$FAKE_HOME/.hermes/state/amem-access.log"
OUT="$(run_hook "what did the team decide about the release process")"
if [ -z "$OUT" ]; then
  fail "log-split: hook produced no output"
fi
LOGLINE="$(tail -n1 "$FAKE_HOME/.hermes/state/amem-access.log" 2>/dev/null)"
if [ -z "$LOGLINE" ]; then
  fail "log-split: no access log line written"
else
  IC="$(printf '%s' "$LOGLINE" | grep -oE 'item_chars=[0-9]+' | cut -d= -f2)"
  GC="$(printf '%s' "$LOGLINE" | grep -oE 'graph_chars=[0-9]+' | cut -d= -f2)"
  CH="$(printf '%s' "$LOGLINE" | grep -oE ' chars=[0-9]+' | cut -d= -f2)"
  if [ -z "$IC" ] || [ -z "$GC" ] || [ -z "$CH" ]; then
    fail "log-split: missing item_chars=/graph_chars=/chars= in log line: $LOGLINE"
  else
    if [ "$IC" -le 0 ]; then
      fail "log-split: item_chars=$IC, expected > 0"
    fi
    if [ "$GC" -le 0 ]; then
      fail "log-split: graph_chars=$GC, expected > 0 (a graph block was present)"
    fi
    FIXED=$(( CH - IC - GC ))
    if [ "$FIXED" -le 0 ]; then
      fail "log-split: chars ($CH) does not exceed item_chars+graph_chars ($((IC + GC))) -- the fixed header/separator text must contribute something"
    fi
  fi
fi

echo
echo "=== case error-500 (fail-open): search always 500 -> EMPTY stdout, no error text ==="
reset_stub
echo 500 >"$WORK/search_status"
OUT="$(run_hook "a real question that will never get an answer")"
if [ -n "$OUT" ]; then
  fail "error-500: expected empty stdout on a 500 search, got: $OUT"
fi

echo
if [ "$FAILURES" -eq 0 ]; then
  echo "ALL CASES PASS"
  exit 0
else
  echo "$FAILURES case(s) FAILED"
  exit 1
fi
