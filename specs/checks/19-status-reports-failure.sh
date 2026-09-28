#!/usr/bin/env bash
# spec-19 — the daily status (deploy/cron/amem-daily-status.sh) must judge the
# consolidation line by the LAST LINE of consolidation-summary.log, not mtime
# alone, so a failed night reports FAILED (with the HTTP code and the newest
# preserved error body) instead of a stale OK (R1, R2), while accepting
# AMEM_STATE_DIR/AMEM_DATA_DIR overrides with no $HOME faking (R3), and while
# leaving a genuinely successful night's OK line and every other section
# byte-shape-unchanged (N1).
#
# The real script always shells out over ssh to a fixed remote host. To drive
# it hermetically (no real host, no live store) this check puts a stub `ssh`
# first on PATH: amem-daily-status.sh always invokes it as
#   ssh <opts...> "$HOST" "MODE='...' bash -s" <<'REMOTE' ... REMOTE
# i.e. the remote command is always the LAST argument, and the heredoc body
# is ssh's own stdin. The stub takes that last argument and runs it locally
# via `bash -c`, which inherits both this process's stdin (the heredoc) and
# its environment (AMEM_STATE_DIR/AMEM_DATA_DIR/HOME) — so the exact
# remote-side script body that a real host would have executed runs locally,
# unmodified, against a throwaway state/data tree under _tmp/.
#
# Cases: failed (R1), ok (R1-CONTROL), newer body (R2), override (R3), regress (N1).
# Usage: bash specs/checks/19-status-reports-failure.sh
# Exit: 0 if every case passes, 1 otherwise.

set -uo pipefail
shopt -s nullglob

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
STATUS_SCRIPT="$REPO/deploy/cron/amem-daily-status.sh"
[ -f "$STATUS_SCRIPT" ] || {
  echo "FAIL: status script not found at $STATUS_SCRIPT" >&2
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
WORK="$(mktemp -d "$REPO/_tmp/spec-19-checks.XXXXXX")" || {
  echo "FAIL: mktemp -d failed" >&2
  exit 1
}
cleanup() { rm -rf "$WORK"; }
trap cleanup EXIT

mkdir -p "$WORK/bin"
cat >"$WORK/bin/ssh" <<'STUB'
#!/usr/bin/env bash
# stub ssh (see file header): run the remote command locally instead of over
# the network. The remote command is always the last argv; ssh's own stdin
# (the heredoc) and env are what `bash -c` inherits here.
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

# ============================================================ case: failed ==
echo "=== case failed (R1): last line is an ERROR line -> FAILED, not OK ==="
STATE_F="$WORK/state-failed"
mkdir -p "$STATE_F"
printf '%s ERROR: consolidate HTTP 503 (opts={"rescore_importance":true}); body preserved at %s/consolidate-error-onlyone.body\n' \
  "$(date -u +%FT%TZ)" "$STATE_F" >"$STATE_F/consolidation-summary.log"
touch "$STATE_F/consolidate-error-onlyone.body"

OUT_F="$(run_status "$STATE_F" "$WORK/data-failed" compact)"
LINE_F="$(printf '%s\n' "$OUT_F" | grep '^amem/cron: consolidation ')"
echo "line: $LINE_F"
case "$LINE_F" in
  *FAILED*) : ;;
  *) fail "case failed: consolidation line does not contain FAILED: $LINE_F" ;;
esac
case "$LINE_F" in
  *503*) : ;;
  *) fail "case failed: consolidation line does not contain the HTTP code 503: $LINE_F" ;;
esac
case "$LINE_F" in
  *OK*) fail "case failed: consolidation line still contains OK: $LINE_F" ;;
  *) : ;;
esac

# ================================================================ case: ok ==
echo
echo "=== case ok (R1-CONTROL): a fresh successful line stays OK with counters ==="
STATE_OK="$WORK/state-ok"
mkdir -p "$STATE_OK"
printf '%s consolidated ok; live_items=42 archived=3 merged=1 call_failures=0\n' \
  "$(date -u +%FT%TZ)" >"$STATE_OK/consolidation-summary.log"

OUT_OK="$(run_status "$STATE_OK" "$WORK/data-ok" compact)"
LINE_OK="$(printf '%s\n' "$OUT_OK" | grep '^amem/cron: consolidation ')"
echo "line: $LINE_OK"
case "$LINE_OK" in
  *OK*) : ;;
  *) fail "case ok: consolidation line does not contain OK: $LINE_OK" ;;
esac
case "$LINE_OK" in
  *archived=3*merged=1*call_failures=0*) : ;;
  *) fail "case ok: consolidation line is missing the counters: $LINE_OK" ;;
esac
case "$LINE_OK" in
  *FAILED*) fail "case ok: consolidation line wrongly contains FAILED: $LINE_OK" ;;
  *) : ;;
esac

# ========================================================= case: newer body =
echo
echo "=== case newer-body (R2): two bodies exist -> the line names the NEWER one ==="
STATE_NB="$WORK/state-newer"
mkdir -p "$STATE_NB"
touch -d '2 hours ago' "$STATE_NB/consolidate-error-older.body" 2>/dev/null ||
  { touch "$STATE_NB/consolidate-error-older.body"; }
sleep 1.1
touch "$STATE_NB/consolidate-error-newer.body"
printf '%s ERROR: consolidate HTTP 500 (opts={}); body preserved at %s/consolidate-error-newer.body\n' \
  "$(date -u +%FT%TZ)" "$STATE_NB" >"$STATE_NB/consolidation-summary.log"

OUT_NB="$(run_status "$STATE_NB" "$WORK/data-newer" compact)"
LINE_NB="$(printf '%s\n' "$OUT_NB" | grep '^amem/cron: consolidation ')"
echo "line: $LINE_NB"
case "$LINE_NB" in
  *consolidate-error-newer.body*) : ;;
  *) fail "case newer-body: line does not name the newer body: $LINE_NB" ;;
esac
case "$LINE_NB" in
  *consolidate-error-older.body*) fail "case newer-body: line names the OLDER body: $LINE_NB" ;;
  *) : ;;
esac

# ============================================================ case: override
echo
echo "=== case override (R3): AMEM_STATE_DIR/AMEM_DATA_DIR work with no \$HOME faking ==="
STATE_OV="$WORK/state-override"
mkdir -p "$STATE_OV"
printf '%s ERROR: consolidate HTTP 503 (opts={}); body preserved at %s/consolidate-error-ov.body\n' \
  "$(date -u +%FT%TZ)" "$STATE_OV" >"$STATE_OV/consolidation-summary.log"
touch "$STATE_OV/consolidate-error-ov.body"

# A $HOME that does not exist and is never read: if the script fell back to
# $HOME/.local/state/amem instead of honouring AMEM_STATE_DIR, this would
# either find nothing (NO summary log) or fail outright — either way it would
# not reach the FAILED/503 assertions below.
FAKE_HOME="$WORK/home-does-not-exist"
OUT_OV="$(run_status "$STATE_OV" "$WORK/data-override" compact "$FAKE_HOME")"
LINE_OV="$(printf '%s\n' "$OUT_OV" | grep '^amem/cron: consolidation ')"
echo "line: $LINE_OV"
case "$LINE_OV" in
  *FAILED*503*) : ;;
  *) fail "case override: expected FAILED+503 with AMEM_STATE_DIR override and a nonexistent \$HOME, got: $LINE_OV" ;;
esac

# ============================================================= case: regress
echo
echo "=== case regress (N1): a full run stays exit 0 with the other sections intact ==="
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
  fail "case regress: exit code was $RC_RG, expected 0"
fi
LINES_RG="$(printf '%s\n' "$OUT_RG" | grep -c '^amem/cron: ')"
if [ "$LINES_RG" -lt 4 ]; then
  fail "case regress: expected at least 4 'amem/cron:' lines (consolidation/backup/service/schedules), found $LINES_RG"
fi
for tag in 'amem/cron: backup ' 'amem/cron: service' 'amem/cron: schedules'; do
  if ! printf '%s\n' "$OUT_RG" | grep -q "^$tag"; then
    fail "case regress: missing expected section starting with '$tag'"
  fi
done
if ! printf '%s\n' "$OUT_RG" | grep -q '^--- full detail ---$'; then
  fail "case regress: --full mode dropped its long-form section header"
fi

echo
if [ "$FAILURES" -eq 0 ]; then
  echo "ALL CASES PASS"
  exit 0
else
  echo "$FAILURES case(s) FAILED"
  exit 1
fi
