#!/usr/bin/env bash
# spec-26 R10: judge one G5 arm with the order-parity instrument, while
# protecting the on-record baseline verdict.json from being clobbered.
#
# WHY THE PROTECT/RESTORE DANCE. `specs/checks/17-order-parity.py` hard-codes
# its verdict output to `/projects/_tmp/g5-rerun/verdict.json` (spec-26's
# Verified Premises: confirmed by reading the script). Every arm run
# therefore overwrites that path with THAT ARM's all-pairs verdict --
# including the reader/baseline re-run, which is the on-record artifact. This
# script backs the original up ONCE (sha256-verified), lets each arm run
# clobber the live path, immediately files the clobbered copy away under the
# arm's own directory, then restores the verified backup -- so by the time
# this script exits, `/projects/_tmp/g5-rerun/verdict.json` is back to
# exactly what it was before, no matter which or how many arms ran.
#
# Usage: g5-arm-run.sh <arm> [--inputs <path>]
#   <arm>            reader | lane-h1 | lane-h2 | lane-h3 (or any future arm)
#   --inputs <path>  override the default
#                    /projects/_tmp/g5-arms/<arm>/inputs.jsonl
#
# Resumable: `17-order-parity.py` itself resumes from READINGS (R3), so a
# re-run after a partial failure (timeout, quota) only requests the missing
# (id, order) pairs.

set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$REPO" || exit 1

ARM="${1:-}"
if [ -z "$ARM" ]; then
  echo "usage: g5-arm-run.sh <arm> [--inputs <path>]" >&2
  exit 2
fi
shift || true

INPUTS_OVERRIDE=""
if [ "${1:-}" = "--inputs" ]; then
  INPUTS_OVERRIDE="${2:-}"
fi

ARMS_DIR="/projects/_tmp/g5-arms"
ARM_DIR="$ARMS_DIR/$ARM"
mkdir -p "$ARM_DIR"

export INPUTS="${INPUTS_OVERRIDE:-$ARM_DIR/inputs.jsonl}"
export READINGS="$ARM_DIR/order-readings.jsonl"
export GRADE_LOG_DIR="$ARM_DIR/grade-logs"

LIVE_VERDICT="/projects/_tmp/g5-rerun/verdict.json"
BACKUP_VERDICT="$ARMS_DIR/baseline-verdict.json"
# spec-26 Verified Premises: the on-record baseline verdict.json's sha256 on
# 2026-09-29. Frozen here; if this ever legitimately changes, it is a
# decision for a human, not a value this script self-updates.
BASELINE_SHA256="6f2d00f98294692f6225bcb42adf85b85ec6ea9be95ce3e3a3b7eca6dec45f7e"

verify_backup_sha() {
  local actual
  actual="$(sha256sum "$BACKUP_VERDICT" | cut -d' ' -f1)"
  if [ "$actual" != "$BASELINE_SHA256" ]; then
    echo "FATAL: $BACKUP_VERDICT sha256 mismatch: got $actual, want $BASELINE_SHA256" >&2
    return 1
  fi
  return 0
}

mkdir -p "$ARMS_DIR"
if [ ! -f "$BACKUP_VERDICT" ]; then
  if [ ! -f "$LIVE_VERDICT" ]; then
    echo "FATAL: no on-record baseline verdict at $LIVE_VERDICT to protect" >&2
    exit 1
  fi
  cp "$LIVE_VERDICT" "$BACKUP_VERDICT"
fi
verify_backup_sha || exit 1

echo "=============== spec-26 g5-arm-run: $ARM ==============="
echo "INPUTS         : $INPUTS"
echo "READINGS       : $READINGS"
echo "GRADE_LOG_DIR  : $GRADE_LOG_DIR"
echo

if [ ! -f "$INPUTS" ]; then
  echo "FATAL: inputs not found: $INPUTS (run specs/checks/26h-arms-dump.sh first)" >&2
  exit 1
fi

python3 specs/checks/17-order-parity.py
PARITY_RC=$?
echo "17-order-parity.py rc=$PARITY_RC (1 == FAIL the bar, not a script error; continuing)"

if [ -f "$LIVE_VERDICT" ]; then
  mv "$LIVE_VERDICT" "$ARM_DIR/verdict-17.json"
  echo "moved $LIVE_VERDICT -> $ARM_DIR/verdict-17.json"
else
  echo "WARNING: $LIVE_VERDICT did not exist after the run (no complete pairs yet?)"
fi

cp "$BACKUP_VERDICT" "$LIVE_VERDICT"
verify_backup_sha || exit 1
echo "restored $LIVE_VERDICT from $BACKUP_VERDICT (sha256 verified)"
echo

python3 specs/checks/g5-arm-verdict.py --arm "$ARM"
VERDICT_RC=$?

echo
echo "=============== summary ==============="
echo "arm            : $ARM"
echo "order-parity rc: $PARITY_RC"
echo "verdict rc     : $VERDICT_RC"
exit "$VERDICT_RC"
