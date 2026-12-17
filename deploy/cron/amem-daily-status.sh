#!/usr/bin/env bash
# amem daily status — consolidation + backup facts for the daily-status-brief.
#
# WHY A SCRIPT AND NOT JUST A PROMPT: the brief is written by an LLM. Asking a
# model to report whether last night's consolidation ran invites a confident
# summary of something it never checked — and this project has been bitten three
# times by "it looked fine" (silent pi refusal, a probe on a stale binary, a
# backup script that exited 0 on failure). So the facts are COLLECTED here, from
# the real logs on the real host, and injected verbatim as context. The model
# formats them; it never invents them.
#
# OUTPUT IS DELIBERATELY TINY by default — three lines, one per component, just
# enough to know it ran plus the numbers that would show a problem. `--full`
# prints the long form for when something looks wrong.
#
# Exits 0 always (a status script that fails the cron job helps nobody); when the
# host is unreachable it says so in the output, which IS the signal.
set -uo pipefail

HOST="${AMEM_HOST:-user@host}"
# Accept both "full" and "--full": the flag form is what a human types, and
# comparing the raw $1 against "full" silently ignored it.
MODE="${1:-compact}"; MODE="${MODE#--}"
# Pass the mode through to the remote side.
REMOTE_MODE="$MODE"

ssh -o ConnectTimeout=25 -o BatchMode=yes -o StrictHostKeyChecking=accept-new \
    "$HOST" "MODE='$REMOTE_MODE' bash -s" <<'REMOTE' 2>/dev/null \
  || echo "AMEM !! host unreachable ($HOST) — consolidation/backup status UNKNOWN"
set -uo pipefail
MODE="${MODE:-compact}"
STATE="${AMEM_STATE_DIR:-$HOME/.local/state/amem}"
DATA="${AMEM_DATA_DIR:-$HOME/.local/share/amem}"
NOW=$(date +%s)
TZNAME=$(date +%Z)

age_of() {  # $1 = epoch of the event
  local d=$(( NOW - $1 )); [ "$d" -lt 0 ] && d=0
  if   [ "$d" -lt 3600 ];   then echo "$(( d / 60 ))m"
  elif [ "$d" -lt 172800 ]; then echo "$(( d / 3600 ))h"
  else echo "$(( d / 86400 ))d"; fi
}
# A run older than 25h means the schedule did not fire last night.
verdict() { if [ $(( NOW - $1 )) -lt 90000 ]; then echo OK; else echo "MISSED(>25h)"; fi; }
num() { printf '%s' "$1" | grep -oE "$2=[0-9]+" | head -1 | cut -d= -f2; }

# ============================ CONSOLIDATION =================================
SUM="$STATE/consolidation-summary.log"
if [ -s "$SUM" ]; then
  # spec-20 R1: decide from the most recent RUN line — a line matching
  # ^<ts> ERROR: or a counter line (one containing archived=) — found by
  # scanning backwards from the end of the file. INFO: lines (e.g. prune
  # records written after the ERROR line) are skipped, so a failure followed
  # by any number of prune lines still reports FAILED, not a stale OK.
  RUN_LINE=$(grep -E '^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:]+Z ERROR:|archived=' "$SUM" | tail -1)
  MT=$(stat -c %Y "$SUM" 2>/dev/null || echo 0)
  if printf '%s' "$RUN_LINE" | grep -qE '^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:]+Z ERROR:'; then
    CODE=$(printf '%s' "$RUN_LINE" | grep -oE 'HTTP [0-9]+' | head -1)
    # spec-19 R2: name the newest preserved body, so the reader does not hunt.
    BODY=$(ls -1t "$STATE"/consolidate-error-*.body 2>/dev/null | head -1)
    MSG="amem/cron: consolidation FAILED — $(age_of "$MT") ago"
    [ -n "$CODE" ] && MSG="$MSG; $CODE"
    [ -n "$BODY" ] && MSG="$MSG; body preserved at $BODY"
    printf '%s\n' "$MSG"
  elif [ -n "$RUN_LINE" ]; then
    V=$(verdict "$MT")
    A=$(num "$RUN_LINE" archived); M=$(num "$RUN_LINE" merged); CF=$(num "$RUN_LINE" call_failures)
    # A run that completed (exit 0, HTTP 200) can still be degraded — nonzero
    # call_failures means some of the night's LLM calls failed even though the
    # overall pass "succeeded". Keep the FAILED/OK/MISSED verdict word as-is
    # (this is not a failure), but do not let that word hide the counter.
    DEGRADED=""
    case "${CF:-}" in
      '' | 0) : ;;
      *) DEGRADED=" !! DEGRADED(call_failures=$CF)" ;;
    esac
    printf 'amem/cron: consolidation %s — %s ago; archived=%s merged=%s call_failures=%s%s\n' \
      "$V" "$(age_of "$MT")" "${A:-?}" "${M:-?}" "${CF:-?}" "$DEGRADED"
  else
    # spec-20 N3: no ERROR or counter line anywhere in the file (e.g. only
    # INFO: prune lines survived) — say so; never guess OK or FAILED.
    printf 'amem/cron: consolidation UNRECOGNISED — no ERROR or counter run line found (%s ago)\n' \
      "$(age_of "$MT")"
  fi
else
  echo "amem/cron: consolidation !! NO summary log — has never completed"
fi

# ================================ BACKUP ====================================
BK=$DATA/backups
NEWEST=$(ls -1dt "$BK"/amem-* 2>/dev/null | head -1)
if [ -n "$NEWEST" ]; then
  MT=$(stat -c %Y "$NEWEST" 2>/dev/null || echo 0)
  SZ=$(du -sh "$NEWEST" 2>/dev/null | cut -f1)
  ITEMS=$(grep -m1 '^live_items' "$NEWEST/MANIFEST.sha256" 2>/dev/null | cut -d= -f2)
  V=$(verdict "$MT")
  # The checksum re-read is the ONLY evidence a backup is usable, so it is in the
  # compact line — not just the long form.
  if ( cd "$NEWEST" && sha256sum -c --quiet MANIFEST.sha256 >/dev/null 2>&1 ); then
    CK='checksums=VALID'
  else
    CK='checksums=!!FAILED'
  fi
  printf 'amem/cron: backup %s — %s (%s ago, %s, items=%s) %s\n' \
    "$V" "$(basename "$NEWEST")" "$(age_of "$MT")" "$SZ" "${ITEMS:-?}" "$CK"
else
  echo "amem/cron: backup !! NO generations — no backup has ever been taken"
fi

# ============================== SERVICE =====================================
H=$(curl -s -m 8 http://127.0.0.1:7420/v1/health 2>/dev/null)
if [ -n "$H" ]; then
  printf 'amem/cron: service %s dirty=%s, %s items, disk %s free\n' \
    "$(printf '%s' "$H" | sed -n 's/.*"build_id":"\([^"]*\)".*/\1/p')" \
    "$(printf '%s' "$H" | sed -n 's/.*"git_dirty":\([a-z]*\).*/\1/p')" \
    "$(printf '%s' "$H" | sed -n 's/.*"live_items":\([0-9]*\).*/\1/p')" \
    "$(df -h / | tail -1 | awk '{print $4}')"
else
  echo "amem/cron: service !! health not answering on :7420"
fi

# --- schedules (always compact: they are the context for the verdicts) ------
# Fields are "M H * * *", so the readable time is H:M with M zero-padded —
# awk '{print $2":"$1}' yields "3:0" for 03:00, which reads like a typo.
hm() { crontab -l 2>/dev/null | grep "$1" | head -1 | awk '{printf "%s:%02d", $2, $1}'; }
printf 'amem/cron: schedules consolidation %s / backup %s (host-local %s)\n' \
  "$(hm consolidate)" "$(hm amem-backup)" "$TZNAME"

# =============================== FULL ONLY ==================================
if [ "$MODE" = "full" ]; then
  echo
  echo "--- full detail ---"
  echo "consolidation counters: $(tail -1 "$SUM" 2>/dev/null | grep -oE '[a-z_]+=[0-9]+' | tr '\n' ' ')"
  echo "consolidation log mtime: $(date -r "$SUM" '+%Y-%m-%d %H:%M:%S %Z' 2>/dev/null)"
  GENS=$(ls -1d "$BK"/*/ 2>/dev/null | wc -l)
  echo "backup generations: $GENS total ($(ls -1d "$BK"/amem-* 2>/dev/null | wc -l) script-made)"
  echo "backup log tail: $(tail -1 "$STATE/backup.log" 2>/dev/null)"
  # Errors in the last 24h only — an all-time count is noise, and the deliberate
  # failure-path tests (see register C50) would inflate it forever.
  if [ -s "$STATE/backup.log" ]; then
    E=$(awk -v cut="$(date -u -d '24 hours ago' +%FT%TZ)" '$0 >= cut && /ERROR/' "$STATE/backup.log" 2>/dev/null | wc -l)
    echo "backup errors in last 24h: $E"
    awk -v cut="$(date -u -d '24 hours ago' +%FT%TZ)" '$0 >= cut && /ERROR/' "$STATE/backup.log" 2>/dev/null | tail -3 | sed 's/^/  /'
  fi
  PB=$(( $(ps -o rss= -p "$(systemctl --user show amem -p MainPID --value 2>/dev/null)" 2>/dev/null | tr -d ' ' || echo 0) / 1024 ))
  echo "service RSS: ${PB} MB"
fi
REMOTE
