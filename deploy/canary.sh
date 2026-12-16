#!/usr/bin/env bash

# Bearer token (Opus full review 2026-12-16, F01): sent when present so the day the service
# requires one these calls keep working. Token from AGENT_MEMORY_BEARER_TOKEN (systemd
# EnvironmentFile) or the 0600 file ~/.config/amem/bearer.env. Empty array = no header sent.
if [ -z "${AGENT_MEMORY_BEARER_TOKEN:-}" ] && [ -r "${AMEM_BEARER_ENV:-$HOME/.config/amem/bearer.env}" ]; then
  . "${AMEM_BEARER_ENV:-$HOME/.config/amem/bearer.env}"
fi
AMEM_AUTH=()
[ -n "${AGENT_MEMORY_BEARER_TOKEN:-}" ] && AMEM_AUTH=(-H "Authorization: Bearer $AGENT_MEMORY_BEARER_TOKEN")

# canary.sh — does amem do what it claims, from a consumer's seat?
#
# WHY THIS EXISTS (2026-12-13): for 40 days the deployment answered `/health` with `entity_graph: true` while the graph
# was not compiled into the binary at all. 4 667 hook firings logged `graph_chars=0` and nobody looked. A health value
# must be a measurement, not an echo of the configuration someone asked for — so this canary asks the questions the
# consumers actually ask, and goes RED when the answer is empty, 404, or absent.
#
# Usage:
#   canary.sh              # one run, human-readable lines, exit 1 if anything is red
#   canary.sh --quiet      # same, prints only failures (cron shape)
# Exit: 0 all green · 1 something red · 2 cannot even reach the base URL
set -uo pipefail

BASE="${AMEM_URL:-http://10.10.10.217:7420}"
TOPIC="${AMEM_TOPIC:-workspace}"
QUIET=0
[ "${1:-}" = "--quiet" ] && QUIET=1

say() { [ "$QUIET" = 1 ] || echo "$@"; }
red=0
fail() { red=1; printf 'RED  %-22s %s\n' "$1" "$2"; }
ok()   { say "$(printf 'ok   %-22s %s' "$1" "$2")"; }

# Truncate first: a failed request must never be reported with the body of the previous one (measured: a graph-context
# timeout showed the SEARCH body, which reads as "the route answered" when it did not).
code_of() { : > "$2"; curl "${AMEM_AUTH[@]}" -s -o "$2" -m 12 -w '%{http_code}' "$1" 2>/dev/null || echo 000; }

# 1. the service answers at all
TMP="$(mktemp)"; trap 'rm -f "$TMP"' EXIT
c=$(code_of "$BASE/v1/health" "$TMP")
case "$c" in
  2*) ok "health" "HTTP $c" ;;
  000) fail "health" "no HTTP response from $BASE"; exit 2 ;;
  *)  fail "health" "HTTP $c" ;;
esac

# 2. a search returns records (the memory is usable, not just alive)
c=$(code_of "$BASE/v1/memory/$TOPIC/search?q=health&k=1" "$TMP")
n=$(grep -o '"key"' "$TMP" 2>/dev/null | wc -l | tr -d ' ')
case "$c" in
  2*) [ "${n:-0}" -ge 1 ] && ok "search" "HTTP $c, $n record(s)" || fail "search" "HTTP $c but no records in the body" ;;
  *)  fail "search" "HTTP $c" ;;
esac

# 3. THE GRAPH — the check that was missing for 40 days. A 404 means the feature was compiled out; an empty entity list
#    means the graph exists but knows nothing. Both are failures, and neither may be reported as healthy.
c=$(code_of "$BASE/v1/memory/$TOPIC/graph-context?q=memory&k=5" "$TMP")
body="$(head -c 400 "$TMP" 2>/dev/null)"
n=$(grep -o '"name"' "$TMP" 2>/dev/null | wc -l | tr -d ' ')
case "$c" in
  404) fail "graph-context" "HTTP 404 — the entity-graph feature is not compiled into this binary" ;;
  2*)  [ "${n:-0}" -ge 1 ] && ok "graph-context" "HTTP $c, $n entit(ies)" \
                            || fail "graph-context" "HTTP $c but zero entities: ${body:-<empty>}" ;;
  000) fail "graph-context" "no HTTP response" ;;
  *)   fail "graph-context" "HTTP $c: ${body:-<empty>}" ;;
esac

[ "$red" = 1 ] && { [ "$QUIET" = 1 ] && echo "amem canary: RED at $(date -u +%FT%TZ) — see the lines above"; exit 1; }
say "amem canary: GREEN at $(date -u +%FT%TZ)"
exit 0
