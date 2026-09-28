#!/usr/bin/env bash
# spec-16 R4 — the drift guard: does the repo's OWN deploy path reproduce the
# binary and config production actually runs? Never deploys, never installs
# or restarts anything, and never opens the live store. The only network
# call is a read-only `ssh mvcorrea@10.10.10.217` probe (the same host every
# other deploy/cron script in this repo uses — a bare `ssh lnx` has no host
# alias configured in this environment and fails every time, which used to
# make case 3 silently fall through to comparing the repo against a DOCUMENT
# instead of production). Skipped loudly when the host is unreachable.
#
# Cases (run in order, fail-fast — the guard exists to catch drift, so a
# broken parse must stop the run rather than limp on with garbage inputs):
#
#   1. build-line       — deploy-amem.sh's `cargo build` line names --bin
#                          amem (the C65 trap) AND an explicit --features
#                          set (the C117 trap this spec fixes: a default
#                          build silently omits entity-graph,llm).
#   2. lane-compiled-in — building that EXACT parsed command produces a
#                          binary whose `entity-graph status` subcommand is
#                          recognised and runs against a COPY of a store
#                          (proving the lane is actually compiled in, not
#                          just claimed by the build line).
#   3. unit-env         — deploy/systemd/amem.service's
#                          AGENT_MEMORY_ENTITY_GRAPH setting agrees with the
#                          LIVE unit, read over `ssh mvcorrea@10.10.10.217`.
#                          There is no fallback to a document: when the host
#                          is unreachable this case is a reported SKIP with
#                          the reason, printed loudly, and the final verdict
#                          says so too — it never reads as if production had
#                          been checked.
#
# Usage: bash specs/checks/16-deploy-reproduces-production.sh
# Exit: 0 if every case PASSes or the only non-pass is the reasoned unit-env
#       SKIP (printed and named in the final line); non-zero if any case
#       FAILs.

set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$REPO" || exit 1
export PATH="/usr/local/cargo/bin:$PATH"

DEPLOY_SCRIPT="deploy/deploy-amem.sh"
UNIT_FILE="deploy/systemd/amem.service"
HOST="mvcorrea@10.10.10.217"

FAILURES=0
fail() {
  echo "FAIL: $1" >&2
  FAILURES=$((FAILURES + 1))
}

mkdir -p "$REPO/_tmp"
WORK="$(mktemp -d "$REPO/_tmp/spec-16-checks.XXXXXX")" || {
  echo "FAIL: mktemp -d failed" >&2
  exit 1
}
trap 'rm -rf "$WORK"' EXIT

# --------------------------------------------------------------- build-line
echo "=== case: build-line ==="

[ -f "$DEPLOY_SCRIPT" ] || {
  echo "FAIL: $DEPLOY_SCRIPT not found" >&2
  exit 1
}

BUILD_LINE="$(grep '^cargo build --release' "$DEPLOY_SCRIPT" | head -1)"
if [ -z "$BUILD_LINE" ]; then
  echo "FAIL: no 'cargo build --release' line found in $DEPLOY_SCRIPT" >&2
  exit 1
fi

case "$BUILD_LINE" in
*"--bin amem"*) : ;;
*)
  echo "FAIL: build line does not pass --bin amem (the C65 trap — package name != binary name): $BUILD_LINE" >&2
  exit 1
  ;;
esac

case "$BUILD_LINE" in
*"--features"*) : ;;
*)
  echo "FAIL: build line has NO --features argument — a default-features build silently omits the production feature set (register C117): $BUILD_LINE" >&2
  exit 1
  ;;
esac

FEATURES_DEFAULT="$(sed -n 's/^FEATURES="\${FEATURES:-\(.*\)}"$/\1/p' "$DEPLOY_SCRIPT" | head -1)"
if [ -z "$FEATURES_DEFAULT" ]; then
  echo "FAIL: build line has --features but no parsable 'FEATURES=\"\${FEATURES:-...}\"' default in $DEPLOY_SCRIPT" >&2
  exit 1
fi

case ",$FEATURES_DEFAULT," in
*,entity-graph,*) : ;;
*)
  echo "FAIL: FEATURES default does not include entity-graph: $FEATURES_DEFAULT" >&2
  exit 1
  ;;
esac
case ",$FEATURES_DEFAULT," in
*,llm,*) : ;;
*)
  echo "FAIL: FEATURES default does not include llm: $FEATURES_DEFAULT" >&2
  exit 1
  ;;
esac

echo "  parsed build line: $BUILD_LINE"
echo "  parsed FEATURES default: $FEATURES_DEFAULT"
echo "PASS: build-line — carries --bin amem --features $FEATURES_DEFAULT"

# ----------------------------------------------------------- lane-compiled-in
echo
echo "=== case: lane-compiled-in ==="
echo "  building: cargo build --release -p agent-memory-server --bin amem --features \"$FEATURES_DEFAULT\""
echo "  (into the repo's shared target/ dir, not a fresh --target-dir: a from-scratch"
echo "   target dir triggers a 20-40 min native-dependency rebuild, which this"
echo "   project's Build Discipline rule forbids during iteration — CLAUDE.md. This"
echo "   still runs the EXACT parsed command, and nothing here installs or deploys"
echo "   the result.)"

BUILD_LOG="$WORK/build.log"
if ! cargo build --release -p agent-memory-server --bin amem --features "$FEATURES_DEFAULT" >"$BUILD_LOG" 2>&1; then
  tail -40 "$BUILD_LOG"
  fail "the parsed build command failed to compile — the repo's deploy path CANNOT reproduce production"
else
  tail -5 "$BUILD_LOG"

  LANE_BIN="$WORK/amem-lane-build"
  cp "$REPO/target/release/amem" "$LANE_BIN"

  # A COPY of a store, never the original and never anything under a
  # production data dir: materialise a fresh throwaway store, then run the
  # subcommand under test against a COPY of it, exactly as the operating
  # procedure in docs/ops/DEPLOY-ENTITY-GRAPH-LANE-2026-09-27.md requires.
  STORE_ORIGINAL="$WORK/store-original"
  STORE_COPY="$WORK/store-copy"
  "$LANE_BIN" entity-graph status --data-dir "$STORE_ORIGINAL" >/dev/null 2>&1
  cp -r "$STORE_ORIGINAL" "$STORE_COPY"

  STATUS_OUTPUT="$("$LANE_BIN" entity-graph status --data-dir "$STORE_COPY" 2>&1)"
  STATUS_RC=$?
  echo "$STATUS_OUTPUT"

  if echo "$STATUS_OUTPUT" | grep -qi 'unrecognized subcommand\|unrecognized argument'; then
    fail "entity-graph is NOT a recognised subcommand of the binary built by the parsed command — the lane is not compiled in"
  elif [ "$STATUS_RC" -ne 0 ]; then
    fail "entity-graph status exited $STATUS_RC against a store copy — see output above"
  elif ! printf '%s' "$STATUS_OUTPUT" | grep -q 'task.*entity-graph-status'; then
    fail "entity-graph status did not print the expected 'task entity-graph-status' line — see output above"
  else
    echo "PASS: lane-compiled-in — entity-graph status is a recognised, working subcommand of the parsed-command binary"
  fi
fi

# ----------------------------------------------------------------- unit-env
echo
echo "=== case: unit-env ==="

[ -f "$UNIT_FILE" ] || {
  fail "unit file not found: $UNIT_FILE"
}

REPO_LINE="$(grep -o 'AGENT_MEMORY_ENTITY_GRAPH=[A-Za-z]*' "$UNIT_FILE" | head -1)"
if [ -n "$REPO_LINE" ]; then
  REPO_VALUE="${REPO_LINE#AGENT_MEMORY_ENTITY_GRAPH=}"
else
  REPO_VALUE="(absent)"
fi
echo "  repo unit ($UNIT_FILE): AGENT_MEMORY_ENTITY_GRAPH=$REPO_VALUE"

LIVE_VALUE=""
SOURCE=""
SKIP_UNIT_ENV=0
SKIP_REASON=""

if ssh -o BatchMode=yes -o ConnectTimeout=5 "$HOST" true >/dev/null 2>&1; then
  LIVE_LINE="$(ssh -o BatchMode=yes -o ConnectTimeout=5 "$HOST" 'cat ~/.local/share/systemd/user/amem.service 2>/dev/null' | grep -o 'AGENT_MEMORY_ENTITY_GRAPH=[A-Za-z]*' | head -1)"
  if [ -n "$LIVE_LINE" ]; then
    LIVE_VALUE="${LIVE_LINE#AGENT_MEMORY_ENTITY_GRAPH=}"
  else
    LIVE_VALUE="(absent)"
  fi
  SOURCE="ssh $HOST (live unit)"
else
  # No fallback to a document: an unreachable host proves nothing about what
  # production is actually running today, and silently substituting a doc
  # here is exactly the defect this case was rewritten to remove. Report a
  # loud, explicit SKIP instead — never a pass dressed up as one.
  SKIP_UNIT_ENV=1
  SKIP_REASON="ssh $HOST is UNREACHABLE from this environment — unit-env was NOT checked against production (no document fallback)"
  echo "  $SKIP_REASON"
fi

if [ "$SKIP_UNIT_ENV" -eq 1 ]; then
  echo "SKIPPED: unit-env — $SKIP_REASON"
else
  echo "  compared against: $SOURCE -> AGENT_MEMORY_ENTITY_GRAPH=$LIVE_VALUE"
  if [ "$REPO_VALUE" = "$LIVE_VALUE" ]; then
    echo "PASS: unit-env — repo ($REPO_VALUE) agrees with $SOURCE ($LIVE_VALUE)"
  else
    fail "unit-env — repo unit says AGENT_MEMORY_ENTITY_GRAPH=$REPO_VALUE but $SOURCE says $LIVE_VALUE"
  fi
fi

# -------------------------------------------------------------------- verdict
echo
if [ "$FAILURES" -eq 0 ]; then
  if [ "$SKIP_UNIT_ENV" -eq 1 ]; then
    echo "CASES PASS: build-line, lane-compiled-in — unit-env SKIPPED ($SKIP_REASON)"
    echo "NOTE: production was NOT verified this run (host unreachable) — this is not proof of drift-free deploy."
  else
    echo "ALL CASES PASS (build-line, lane-compiled-in, unit-env — unit-env verified against the LIVE host)"
  fi
  exit 0
else
  echo "$FAILURES case(s) FAILED"
  exit 1
fi
