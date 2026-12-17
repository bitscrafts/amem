#!/usr/bin/env bash
# HISTORICAL — replaced by the binary subcommand `amem job consolidate-health`; the timer runs amem-consolidate-health.service. Kept for provenance; do not run.
# amem consolidation health watch (suggestion c).
#
# WHAT THIS IS
# ------------
# The nightly consolidation already computes ~20 counters and writes them to
# `consolidation-summary.log`. NOTHING watches them. A pass that silently stops
# working — or starts failing in a new way — looks exactly like a quiet night:
# cron exits 0, HTTP is 200, and the summary line scrolls into a log nobody
# reads. This script reads that line and shouts when a counter moves the wrong
# way.
#
# The specific failure shape this exists for is documented in the code itself
# (consolidate.rs, near `conflicts_validated`): "conflicts_validated=0 with HTTP
# 200 and cron exit 0" — a failed pass that looks clean.
#
# WHAT IT DOES NOT DO
# -------------------
# It does not know what the numbers SHOULD be. It cannot tell a genuinely quiet
# week from a broken one. It only compares against a previous run and against
# absolute conditions that are unambiguously broken (e.g. LLM calls made, all
# failing). Thresholds below are stated with their reasoning; adjust as the
# real distribution becomes known rather than trusting the defaults forever.
#
# Exit codes:
#   0  healthy (or no baseline yet — first run establishes one)
#   1  ALERT — a counter moved the wrong way, details on stderr
#   2  could not evaluate (missing summary, unparsable line)
#
# Usage:  consolidate-health.sh [--baseline]   (--baseline records without alerting)

set -uo pipefail

STATE_DIR="${AMEM_STATE_DIR:-$HOME/.local/state/amem}"
SUMMARY="${AMEM_CONSOLIDATE_SUMMARY:-$STATE_DIR/consolidation-summary.log}"
BASELINE="${AMEM_CONSOLIDATE_BASELINE:-$STATE_DIR/consolidate-health-baseline.env}"
LOG="${AMEM_CONSOLIDATE_HEALTH_LOG:-$STATE_DIR/consolidate-health.log}"

log() {
  mkdir -p "$(dirname "$LOG")" 2>/dev/null
  printf '%s %s\n' "$(date -u +%FT%TZ)" "$*" >> "$LOG" 2>/dev/null
  printf '%s %s\n' "$(date -u +%FT%TZ)" "$*" >&2
}
die() { log "ERROR: $*"; exit 2; }

[ -f "$SUMMARY" ] || die "no consolidation summary at $SUMMARY"

# The LAST line is the most recent run.
LINE="$(grep -v '^[[:space:]]*$' "$SUMMARY" | tail -1)"
[ -n "$LINE" ] || die "summary is empty"

# Parse `key=value` pairs into a lookup.
declare -A C=()
for kv in $LINE; do
  case "$kv" in
    *=*) C["${kv%%=*}"]="${kv#*=}" ;;
  esac
done

geti() { local v="${C[$1]:-}"; case "$v" in ''|*[!0-9]*) echo "" ;; *) echo "$v" ;; esac; }

# A line that parses to NO known counter at all is not a quiet night — it is a
# summary we cannot read (format changed, truncated write, wrong file). Treat it
# as unmeasurable rather than letting it fall through to "ok" with every counter
# empty. Found by this repo's own self-check (T5), which is the point of it.
PARSED_ANY=0
for k in llm_calls validated call_failures unparseable rescored archived merged conflicts lint_issues; do
  [ -n "${C[$k]:-}" ] && PARSED_ANY=1 && break
done
[ "$PARSED_ANY" -eq 1 ] || die "summary line has no recognizable counters; raw line follows: $LINE"

LLM_CALLS="$(geti llm_calls)"
VALIDATED="$(geti validated)"
UNPARSEABLE="$(geti unparseable)"
CALL_FAILURES="$(geti call_failures)"
FALSE_POS="$(geti conflicts_false_positive)"; [ -n "$FALSE_POS" ] || FALSE_POS="$(geti false_pos)"
LINT="$(geti lint_issues)"
PLANS_HELD="$(geti plans_held)"
SYNTH_FAILED="$(geti merge_synth_failed)"

ALERTS=()

# ---- absolute conditions: unambiguously broken, no baseline needed ----------
# LLM calls made but NOTHING validated: the documented "failed pass looks clean".
if [ -n "$LLM_CALLS" ] && [ -n "$VALIDATED" ]; then
  if [ "$LLM_CALLS" -gt 0 ] && [ "$VALIDATED" -eq 0 ]; then
    ALERTS+=("FAILED PASS: llm_calls=$LLM_CALLS but validated=0 — calls were made and none validated (the documented 'looks clean' shape)")
  fi
fi
# Every call failing is not a quiet night, it is a broken provider.
if [ -n "$CALL_FAILURES" ] && [ -n "$LLM_CALLS" ]; then
  if [ "$CALL_FAILURES" -gt 0 ] && [ "$LLM_CALLS" -gt 0 ] && [ "$CALL_FAILURES" -ge "$LLM_CALLS" ]; then
    ALERTS+=("PROVIDER DOWN: call_failures=$CALL_FAILURES of llm_calls=$LLM_CALLS — every call failed")
  fi
fi
# Synthesis failing on every attempt it makes.
if [ -n "$SYNTH_FAILED" ] && [ -n "$VALIDATED" ]; then
  if [ "$SYNTH_FAILED" -gt 0 ] && [ "$VALIDATED" -gt 0 ] && [ "$SYNTH_FAILED" -gt "$VALIDATED" ]; then
    ALERTS+=("merge_synth_failed=$SYNTH_FAILED exceeds validated=$VALIDATED — the synthesis step is not converging")
  fi
fi

# ---- relative: compared against the recorded baseline ----------------------
if [ -f "$BASELINE" ]; then
  # shellcheck disable=SC1090
  . "$BASELINE"
  rel() { # name, current, base, multiplier_allowed
    local n="$1" cur="$2" base="$3" mult="$4"
    [ -n "$cur" ] && [ -n "$base" ] || return 0
    # only alert when the baseline was meaningful (>=1) and growth exceeds mult
    [ "$base" -ge 1 ] || return 0
    local limit=$(( base * mult ))
    if [ "$cur" -gt "$limit" ]; then
      ALERTS+=("$n rose: $base -> $cur (> ${mult}x baseline)")
    fi
  }
  # A tripling of false positives or lint issues is the documented regression
  # signal; 3x is chosen because nightly counts on this store move by tens, not
  # multiples, so 3x means a mechanism changed rather than noise.
  rel "conflicts_false_positive" "$FALSE_POS" "${B_conflicts_false_positive:-}" 3
  rel "lint_issues"             "$LINT"      "${B_lint_issues:-}"             3
  # plans_held is a backlog: alert if it grows 3x (work accumulating unreviewed)
  rel "plans_held"              "$PLANS_HELD" "${B_plans_held:-}"             3
fi

# ---- record ----------------------------------------------------------------
{
  echo "B_conflicts_false_positive=${FALSE_POS:-}"
  echo "B_lint_issues=${LINT:-}"
  echo "B_plans_held=${PLANS_HELD:-}"
  echo "B_validated=${VALIDATED:-}"
  echo "B_llm_calls=${LLM_CALLS:-}"
} > "$BASELINE"

if [ "${1:-}" = "--baseline" ]; then
  log "baseline recorded (no alert): validated=${VALIDATED:-?} llm_calls=${LLM_CALLS:-?} false_pos=${FALSE_POS:-?} lint=${LINT:-?} plans_held=${PLANS_HELD:-?}"
  exit 0
fi

if [ "${#ALERTS[@]}" -eq 0 ]; then
  log "ok: validated=${VALIDATED:-?} llm_calls=${LLM_CALLS:-?} false_pos=${FALSE_POS:-?} lint=${LINT:-?} plans_held=${PLANS_HELD:-?} synth_failed=${SYNTH_FAILED:-?}"
  exit 0
fi

echo "!! CONSOLIDATION HEALTH ALERT !!" >&2
for a in "${ALERTS[@]}"; do echo "  - $a" >&2; done
echo "  full summary line:" >&2
echo "    $LINE" >&2
log "ALERT (${#ALERTS[@]}): $(printf '%s; ' "${ALERTS[@]}")"
exit 1
