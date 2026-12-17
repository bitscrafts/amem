#!/usr/bin/env bash
# HISTORICAL — self-check for the retired consolidate-health.sh; the Rust job has its own tests (consolidate_health_tests.rs).
# Proof that `consolidate-health.sh` can actually FAIL.
#
# The defect class this project keeps hitting is a checker that cannot fail
# (top_k_overlap trivially N; the C48 gate fed the wrong vocabulary; the D3
# falsification that passed for the wrong reason). A health watcher that always
# says "ok" is worse than none, because it manufactures confidence.
#
# Every case here runs against a temporary summary file with controlled content:
# no network, no LLM, no real store. Milliseconds.
#
# Usage: deploy/consolidate-health-selfcheck.sh
# Exit:  0 if every case behaved as expected, 1 otherwise.

set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
WATCH="$HERE/consolidate-health.sh"
[ -x "$WATCH" ] || { echo "consolidate-health.sh not found/executable at $WATCH" >&2; exit 1; }

SCRATCH="$(mktemp -d "${TMPDIR:-/tmp}/amem-ch-selfcheck.XXXXXX")"
cleanup() { rm -rf "$SCRATCH"; }
trap cleanup EXIT

FAILURES=0
expect() {
  local name="$1" want="$2" got="$3"
  if [ "$got" = "$want" ]; then
    echo "  ok   $name (exit=$got)"
  else
    echo "  FAIL $name (wanted exit=$want, got exit=$got)"
    FAILURES=$((FAILURES + 1))
  fi
}

run_case() { # summary_line -> exit code
  local line="$1"
  local sum="$SCRATCH/summary.log"
  printf '%s\n' "$line" > "$sum"
  AMEM_CONSOLIDATE_SUMMARY="$sum" \
  AMEM_CONSOLIDATE_BASELINE="$SCRATCH/base-$$.env" \
  AMEM_CONSOLIDATE_HEALTH_LOG="$SCRATCH/health.log" \
    "$WATCH" >/dev/null 2>"$SCRATCH/err"
  echo $?
}

# A healthy-looking night: calls made, most validated.
HEALTHY="rescored=27 typed=15 archived=61 merged=48 sem_merged=13 conflicts=12 validated=79 pairs_sent=82 call_failures=0 unparseable=3 conflicts_false_positive=42 plans_merged=6 plans_unrecognized=6 plans_held=29 merge_synth_failed=14 llm_calls=82 lint_issues=391"

echo "== consolidate-health.sh self-check =="

# T1 — a healthy night passes.
expect "T1 healthy night passes" 0 "$(run_case "$HEALTHY")"

# T2 — THE documented failure shape: calls made, nothing validated.
#      This is the whole reason the watcher exists.
BAD="rescored=25 typed=10 archived=40 merged=30 sem_merged=8 conflicts=3000 validated=0 pairs_sent=3000 call_failures=0 unparseable=0 conflicts_false_positive=0 plans_held=0 merge_synth_failed=0 llm_calls=3027 lint_issues=100"
expect "T2 llm_calls>0 with validated=0 trips the watcher" 1 "$(run_case "$BAD")"

# T3 — every LLM call failed: provider down, not a quiet night.
DOWN="rescored=20 typed=5 archived=10 merged=5 sem_merged=0 conflicts=50 validated=0 pairs_sent=0 call_failures=50 unparseable=0 conflicts_false_positive=0 plans_held=0 merge_synth_failed=0 llm_calls=50 lint_issues=10"
expect "T3 all calls failing trips the watcher" 1 "$(run_case "$DOWN")"

# T4 — a genuinely quiet night (no LLM work at all) must NOT alert.
QUIET="rescored=0 typed=0 archived=0 merged=0 sem_merged=0 conflicts=0 validated=0 pairs_sent=0 call_failures=0 unparseable=0 conflicts_false_positive=0 plans_held=0 merge_synth_failed=0 llm_calls=0 lint_issues=0"
expect "T4 a quiet night (no calls made) does NOT alert" 0 "$(run_case "$QUIET")"

# T5 — unparsable summary must be exit 2, not a silent pass.
sum="$SCRATCH/summary.log"
echo "this is not a counter line at all" > "$sum"
AMEM_CONSOLIDATE_SUMMARY="$sum" AMEM_CONSOLIDATE_BASELINE="$SCRATCH/b5.env" \
AMEM_CONSOLIDATE_HEALTH_LOG="$SCRATCH/h5.log" "$WATCH" >/dev/null 2>&1
expect "T5 an unparsable summary is exit 2, not a pass" 2 "$?"

# T6 — missing summary file must be exit 2.
AMEM_CONSOLIDATE_SUMMARY="$SCRATCH/does-not-exist.log" AMEM_CONSOLIDATE_BASELINE="$SCRATCH/b6.env" \
AMEM_CONSOLIDATE_HEALTH_LOG="$SCRATCH/h6.log" "$WATCH" >/dev/null 2>&1
expect "T6 a missing summary is exit 2" 2 "$?"

echo
if [ "$FAILURES" -eq 0 ]; then
  echo "ALL CASES BEHAVED AS EXPECTED — the watcher can fail, and fails for the right reasons."
  exit 0
fi
echo "$FAILURES case(s) did NOT behave as expected."
exit 1
