#!/usr/bin/env bash
# spec-20 — the failure alert must survive repeated failures.
#
# The bug: amem-consolidate-cron.sh wrote prune "INFO: pruned old error body
# …" lines AFTER the ERROR line on any failure that pushed the error-body
# count past AMEM_CONSOLIDATE_ERROR_KEEP, and amem-daily-status.sh judged
# ONLY the file's last line (`tail -1`). So once pruning started firing, the
# INFO line — not the ERROR line — became the last line, and the status
# script fell through to the mtime path and reported a stale-but-fresh OK.
# Ten consecutive failures (default ERROR_BODY_KEEP) is enough to hide an
# eleventh, and every failure after it.
#
# The fix has two parts:
#   R1 (amem-daily-status.sh): decide from the last RUN line — an ERROR:
#     line or a counter line (one containing archived=) — scanning backwards
#     and skipping INFO: lines, not just the file's last line.
#   R4 (amem-consolidate-cron.sh): prune BEFORE the ERROR line is appended,
#     so tail -1 is the ERROR line for every consumer, not just this script.
#
# Both are required (see the spec's "Key decision"): R4 alone only fixes
# today's shape; R1 alone is the belt to R4's suspenders.
#
# `repeat-failures` and `order` drive the REAL cron script
# (deploy/cron/amem-consolidate-cron.sh) against a stub HTTP server on a
# spare port — never the live amem service or the live store — using the
# same pattern as specs/checks/14-cron-keeps-error-body.sh. The other cases
# drive the REAL status script (deploy/cron/amem-daily-status.sh) via a stub
# `ssh` on PATH — the same pattern as specs/checks/19-status-reports-failure.sh
# — because amem-daily-status.sh always ships its logic inside a remote
# heredoc executed over ssh.
#
# Cases: repeat-failures (R5), info-tail (R1), order (R4), ok-control (R3),
# only-info (N3), stale-ok (N3), regress (N1).
# Usage: bash specs/checks/20-status-survives-repeat-failures.sh
# Exit: 0 if every case passes, 1 otherwise.

set -uo pipefail
shopt -s nullglob

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
STATUS_SCRIPT="$REPO/deploy/cron/amem-daily-status.sh"
CRON_SCRIPT="$REPO/deploy/cron/amem-consolidate-cron.sh"
[ -f "$STATUS_SCRIPT" ] || {
  echo "FAIL: status script not found at $STATUS_SCRIPT" >&2
  exit 1
}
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
WORK="$(mktemp -d "$REPO/_tmp/spec-20-checks.XXXXXX")" || {
  echo "FAIL: mktemp -d failed" >&2
  exit 1
}

SERVER_PID=""
cleanup() {
  local ec=$?
  # Deliberately no `wait` on the killed server PID: in this sandboxed shell,
  # waiting on a just-SIGTERM'd background job inside an EXIT trap was
  # observed to abort the trap itself (the script's own final exit code
  # became the killed child's 128+15, clobbering an already-decided 0/1).
  # kill -9 plus no wait avoids the race; the OS reaps the zombie once this
  # script's process itself exits.
  [ -n "$SERVER_PID" ] && kill -9 "$SERVER_PID" 2>/dev/null
  rm -rf "$WORK"
  return "$ec"
}
trap cleanup EXIT

# ------------------------------------------------------------ ssh stub -----
# See specs/checks/19-status-reports-failure.sh header for why this works:
# amem-daily-status.sh always invokes ssh as
#   ssh <opts...> "$HOST" "MODE='...' bash -s" <<'REMOTE' ... REMOTE
# so the remote command is always the last argv, and the heredoc body is
# ssh's own stdin — the stub runs that command locally via `bash -c`, which
# inherits this process's stdin and env (AMEM_STATE_DIR/AMEM_DATA_DIR/HOME).
mkdir -p "$WORK/bin"
cat >"$WORK/bin/ssh" <<'STUB'
#!/usr/bin/env bash
cmd="${@: -1}"
exec bash -c "$cmd"
STUB
chmod +x "$WORK/bin/ssh"

# $1=STATE dir $2=DATA dir $3=mode $4=HOME override (default: real $HOME)
run_status() {
  PATH="$WORK/bin:$PATH" \
    AMEM_STATE_DIR="$1" \
    AMEM_DATA_DIR="$2" \
    HOME="${4:-$HOME}" \
    bash "$STATUS_SCRIPT" "$3"
}

status_consolidation_line() {
  printf '%s\n' "$1" | grep '^amem/cron: consolidation '
}

# --------------------------------------------------------- stub server -----
# Same pattern as specs/checks/14-cron-keeps-error-body.sh: a real HTTP
# server on a spare localhost port, /v1/health always 200, /v1/memory/
# consolidate controlled by a mode file so the cron script sees genuine
# non-200 responses over a real socket — never a fake curl.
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
            self._respond(500, {"error": "stub: forced consolidate failure (spec-20 check)"})
        else:
            self._respond(200, {"live_items": 3, "memories_rescored": 1})

port = int(sys.argv[1])
http.server.HTTPServer(("127.0.0.1", port), Handler).serve_forever()
PYEOF

STUB_MODE_FILE="$MODE_FILE" python3 "$WORK/stub_server.py" "$PORT" &
SERVER_PID=$!
disown "$SERVER_PID" 2>/dev/null || true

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

# $1=state dir $2=ERROR_BODY_KEEP
run_cron() {
  AMEM_STATE_DIR="$1" \
    AMEM_URL="http://127.0.0.1:$PORT" \
    AMEM_CONSOLIDATE_OPTS='{"synthesise":false}' \
    AMEM_CONSOLIDATE_KEEP=4 \
    AMEM_CONSOLIDATE_ERROR_KEEP="$2" \
    bash "$CRON_SCRIPT" >/dev/null 2>&1
}

# ================================================== case: repeat-failures ==
# R5 — the case that must fail on the pre-implementation tree: 11 consecutive
# real failures with ERROR_BODY_KEEP=10 (the production default), mirroring
# the spec's own "night 11" example (premise 3). The status must still read
# FAILED for the final night, not a stale OK from a trailing prune line.
echo "=== case repeat-failures (R5): 11 consecutive failures, ERROR_KEEP=10 -> still FAILED ==="
STATE_RF="$WORK/state-repeat"
mkdir -p "$STATE_RF"
echo 500 >"$MODE_FILE"
i=1
while [ "$i" -le 11 ]; do
  run_cron "$STATE_RF" 10
  i=$((i + 1))
done

echo "consolidation-summary.log after 11 failures:"
sed 's/^/  /' "$STATE_RF/consolidation-summary.log"

OUT_RF="$(run_status "$STATE_RF" "$WORK/data-repeat" compact)"
LINE_RF="$(status_consolidation_line "$OUT_RF")"
echo "status line: $LINE_RF"
case "$LINE_RF" in
  *FAILED*) : ;;
  *) fail "repeat-failures: expected FAILED after 11 consecutive failures, got: $LINE_RF" ;;
esac
case "$LINE_RF" in
  *500*) : ;;
  *) fail "repeat-failures: expected HTTP 500 in the line, got: $LINE_RF" ;;
esac
case "$LINE_RF" in
  *OK*) fail "repeat-failures: line wrongly contains OK: $LINE_RF" ;;
  *) : ;;
esac

# ------------------------------------------------ revert-demo (evidence) ---
# Evidence this case fails on the pre-fix behaviour, without editing the
# scripts under test: reproduce the OLD status decision (tail -1) directly
# against the same summary log this run just produced, at the exact site
# spec-20 changes (deploy/cron/amem-daily-status.sh's consolidation verdict).
OLD_LAST="$(tail -1 "$STATE_RF/consolidation-summary.log")"
echo "old (tail -1) decision would read: $OLD_LAST"
case "$OLD_LAST" in
  *'ERROR:'*) echo "  (old logic: would have reported FAILED here too)" ;;
  *) echo "  (old logic: last line is NOT an ERROR: line -> falls through to the OK/mtime path -> reports OK) -- THIS IS THE BUG spec-20 FIXES" ;;
esac

# ============================================================ case: info-tail
# R1 — hand-written summary: last line is an INFO: prune record, preceded by
# an ERROR line. Must still report FAILED.
echo
echo "=== case info-tail (R1): ERROR line followed by an INFO: prune line -> still FAILED ==="
STATE_IT="$WORK/state-info-tail"
mkdir -p "$STATE_IT"
{
  printf '%s ERROR: consolidate HTTP 500 (opts={}); body preserved at %s/consolidate-error-x.body\n' \
    "$(date -u +%FT%TZ)" "$STATE_IT"
  printf '%s INFO: pruned old error body %s/consolidate-error-old.body (retention=10)\n' \
    "$(date -u +%FT%TZ)" "$STATE_IT"
} >"$STATE_IT/consolidation-summary.log"
touch "$STATE_IT/consolidate-error-x.body"

OUT_IT="$(run_status "$STATE_IT" "$WORK/data-info-tail" compact)"
LINE_IT="$(status_consolidation_line "$OUT_IT")"
echo "status line: $LINE_IT"
case "$LINE_IT" in
  *FAILED*) : ;;
  *) fail "info-tail: expected FAILED with an INFO: line last, got: $LINE_IT" ;;
esac
case "$LINE_IT" in
  *OK*) fail "info-tail: line wrongly contains OK: $LINE_IT" ;;
  *) : ;;
esac

# =============================================================== case: order
# R4 — drive the real cron script's non-200 path with ERROR_BODY_KEEP=1 for
# two consecutive failures, so the second run's own prune fires. The prune
# INFO: line(s) must precede the ERROR line, which must be the file's last
# line (summary is rotated fresh every run, so this run's file holds only
# this run's writes).
echo
echo "=== case order (R4): real cron non-200 path -> ERROR line is last, INFO precedes it ==="
STATE_OR="$WORK/state-order"
mkdir -p "$STATE_OR"
echo 500 >"$MODE_FILE"
run_cron "$STATE_OR" 1
run_cron "$STATE_OR" 1

echo "consolidation-summary.log after 2 failures with ERROR_KEEP=1:"
sed 's/^/  /' "$STATE_OR/consolidation-summary.log"

LAST_LINE_OR="$(tail -1 "$STATE_OR/consolidation-summary.log")"
case "$LAST_LINE_OR" in
  *'ERROR:'*) : ;;
  *) fail "order: last line of summary is not an ERROR: line: $LAST_LINE_OR" ;;
esac
if grep -q 'INFO: pruned old error body' "$STATE_OR/consolidation-summary.log"; then
  INFO_LINENO=$(grep -n 'INFO: pruned old error body' "$STATE_OR/consolidation-summary.log" | tail -1 | cut -d: -f1)
  ERROR_LINENO=$(grep -n 'ERROR:' "$STATE_OR/consolidation-summary.log" | tail -1 | cut -d: -f1)
  if [ "$INFO_LINENO" -ge "$ERROR_LINENO" ]; then
    fail "order: an INFO: prune line (line $INFO_LINENO) does not precede the ERROR line (line $ERROR_LINENO)"
  fi
else
  fail "order: expected at least one 'INFO: pruned old error body' line with ERROR_KEEP=1 after 2 failures"
fi

# ========================================================= case: ok-control
# R3 — a fresh summary ending in a counter line stays OK with counters,
# unchanged from spec-19.
echo
echo "=== case ok-control (R3): fresh counter line -> OK + counters (unchanged) ==="
STATE_OK="$WORK/state-ok"
mkdir -p "$STATE_OK"
printf '%s consolidated ok; live_items=42 archived=3 merged=1 call_failures=0\n' \
  "$(date -u +%FT%TZ)" >"$STATE_OK/consolidation-summary.log"

OUT_OK="$(run_status "$STATE_OK" "$WORK/data-ok" compact)"
LINE_OK="$(status_consolidation_line "$OUT_OK")"
echo "status line: $LINE_OK"
case "$LINE_OK" in
  *OK*) : ;;
  *) fail "ok-control: expected OK, got: $LINE_OK" ;;
esac
case "$LINE_OK" in
  *archived=3*merged=1*call_failures=0*) : ;;
  *) fail "ok-control: missing counters: $LINE_OK" ;;
esac
case "$LINE_OK" in
  *FAILED*) fail "ok-control: line wrongly contains FAILED: $LINE_OK" ;;
  *) : ;;
esac

# ========================================================== case: only-info
# N3 — a summary containing ONLY INFO: lines (no ERROR, no counter line
# anywhere) must not report FAILED, and must not report a false OK with
# counters — it must say the run line is unrecognised.
echo
echo "=== case only-info (N3): summary has only INFO: lines -> neither FAILED nor false OK ==="
STATE_INFO="$WORK/state-only-info"
mkdir -p "$STATE_INFO"
printf '%s INFO: pruned old error body %s/consolidate-error-a.body (retention=10)\n' \
  "$(date -u +%FT%TZ)" "$STATE_INFO" >"$STATE_INFO/consolidation-summary.log"
printf '%s INFO: pruned old error body %s/consolidate-error-b.body (retention=10)\n' \
  "$(date -u +%FT%TZ)" "$STATE_INFO" >>"$STATE_INFO/consolidation-summary.log"

OUT_INFO="$(run_status "$STATE_INFO" "$WORK/data-only-info" compact)"
LINE_INFO="$(status_consolidation_line "$OUT_INFO")"
echo "status line: $LINE_INFO"
case "$LINE_INFO" in
  *FAILED*) fail "only-info: line wrongly contains FAILED: $LINE_INFO" ;;
  *) : ;;
esac
case "$LINE_INFO" in
  *OK*) fail "only-info: line wrongly contains OK (false success): $LINE_INFO" ;;
  *) : ;;
esac
case "$LINE_INFO" in
  *archived=*) fail "only-info: line wrongly fabricates counters: $LINE_INFO" ;;
  *) : ;;
esac
if [ -z "$LINE_INFO" ]; then
  fail "only-info: no consolidation line printed at all (a silently blank result is also forbidden by N3)"
fi

# =========================================================== case: stale-ok
# N3 — a counter line older than 25h must stay MISSED(>25h), unchanged.
# Uses a FRESH mtime is exactly what this case must NOT have — the whole
# point is to assert on staleness, contrasting ok-control's fresh mtime.
echo
echo "=== case stale-ok (N3): counter line older than 25h -> MISSED(>25h), unchanged ==="
STATE_STALE="$WORK/state-stale"
mkdir -p "$STATE_STALE"
printf '%s consolidated ok; live_items=42 archived=3 merged=1 call_failures=0\n' \
  "$(date -u -d '26 hours ago' +%FT%TZ)" >"$STATE_STALE/consolidation-summary.log"
touch -d '26 hours ago' "$STATE_STALE/consolidation-summary.log"

OUT_STALE="$(run_status "$STATE_STALE" "$WORK/data-stale" compact)"
LINE_STALE="$(status_consolidation_line "$OUT_STALE")"
echo "status line: $LINE_STALE"
case "$LINE_STALE" in
  *'MISSED(>25h)'*) : ;;
  *) fail "stale-ok: expected MISSED(>25h), got: $LINE_STALE" ;;
esac
case "$LINE_STALE" in
  *FAILED*) fail "stale-ok: line wrongly contains FAILED: $LINE_STALE" ;;
  *) : ;;
esac

# ============================================================= case: regress
# N1 — a full status run in a stub tree stays exit 0 with the other sections
# (backup/service/schedules) present and unchanged in shape.
echo
echo "=== case regress (N1): full status run -> exit 0, other sections unchanged ==="
STATE_RG="$WORK/state-regress"
DATA_RG="$WORK/data-regress"
mkdir -p "$STATE_RG" "$DATA_RG"
printf '%s consolidated ok; live_items=10 archived=0 merged=0 call_failures=0\n' \
  "$(date -u +%FT%TZ)" >"$STATE_RG/consolidation-summary.log"

set +e
OUT_RG="$(run_status "$STATE_RG" "$DATA_RG" full)"
RC_RG=$?
set -e 2>/dev/null || true
echo "$OUT_RG"
if [ "$RC_RG" -ne 0 ]; then
  fail "regress: exit code was $RC_RG, expected 0"
fi
LINES_RG="$(printf '%s\n' "$OUT_RG" | grep -c '^amem/cron: ')"
if [ "$LINES_RG" -lt 4 ]; then
  fail "regress: expected at least 4 'amem/cron:' lines (consolidation/backup/service/schedules), found $LINES_RG"
fi
for tag in 'amem/cron: backup ' 'amem/cron: service' 'amem/cron: schedules'; do
  if ! printf '%s\n' "$OUT_RG" | grep -q "^$tag"; then
    fail "regress: missing expected section starting with '$tag'"
  fi
done
if ! printf '%s\n' "$OUT_RG" | grep -q '^--- full detail ---$'; then
  fail "regress: --full mode dropped its long-form section header"
fi

echo
if [ "$FAILURES" -eq 0 ]; then
  echo "ALL CASES PASS"
  exit 0
else
  echo "$FAILURES case(s) FAILED"
  exit 1
fi
