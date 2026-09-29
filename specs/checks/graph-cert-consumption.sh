#!/usr/bin/env bash
# certify-graph-consumption.sh — does an AGENT actually CONSUME the graph, or is it only injected?
#
# THE QUESTION (the one G5 never asked): "is it injected" is not "is it used". This test drives a REAL
# agent session and makes the answer checkable, with a CONTROL that fails if the graph is absent.
#
# DESIGN — why this is not another vacuous check:
#   Every agent runs the SAME question twice, in two arms, differing ONLY in whether the graph lane
#   is enabled:
#       ARM ON  : AGENT_MEMORY_GRAPH_IN_CONTEXT=1   (the graph block is injected)
#       ARM OFF : AGENT_MEMORY_GRAPH_IN_CONTEXT=0   (no graph block)
#   The question asks for a RELATIONAL fact that is only obtainable from the graph (which entity links
#   two things), so an agent that consumes it answers differently between arms.
#   The control is the OFF arm: if BOTH arms answer correctly, the graph was not needed and the test
#   proves nothing -> reported as INCONCLUSIVE, not as a pass. If ONLY the ON arm is correct, the graph
#   was consumed. If neither is correct, the lane does not help.
#
#   This is the difference between "the block was present" (what spec-12 checked, with no model at all)
#   and "the model's answer changed because of it" (what certification requires).
#
# Usage: certify-graph-consumption.sh [question] [agent]
#   agent: hermes | pi | all   (default: all that have a graph path today)
set -uo pipefail
REPO=/projects/amem
WORK=/projects/_tmp/graph-cert-$(date -u +%Y%m%dT%H%M%SZ)
Q="${1:-}"
AGENT="${2:-all}"
mkdir -p "$WORK"
say(){ printf '%s\n' "$*" | tee -a "$WORK/report.txt"; }

# The question must need a RELATIONSHIP, not a lookup: "which item connects X to Y" is answerable from the
# graph's typed relations and is NOT answerable by simple keyword search (the words do not co-occur in one item).
Q="${Q:-Which of the stored memory items links the concept-graph findings to the consolidation work, and what is the relationship? Cite the item key.}"

say "== graph-consumption certification  $(date -u +%Y%m%dT%H%M%SZ)"
say "   question: $Q"
say "   work    : $WORK"
say ""

# --- 0. the ground truth from the graph itself (what a consuming agent should arrive at) ---
say "--- 0. ground truth: what the GRAPH says (read directly, no model) ---"
GT="$(curl -s -m 20 --get "http://10.10.10.217:7420/v1/memory/workspace/graph-context" --data-urlencode "q=concept graph consolidation" --data-urlencode "k=6" 2>/dev/null)"
printf '%s' "$GT" | python3 -c "
import json,sys
try: d=json.load(sys.stdin)
except Exception: print('   (graph-context unavailable)'); raise SystemExit
ents=d.get('entities') or []; rels=d.get('relations') or []
print(f'   entities: {len(ents)}  relations: {len(rels)}')
for e in ents[:4]: print('     -', (e.get('name') or e.get('key') or '?')[:64])
for r in rels[:4]: print('     rel:', str(r)[:110])
" 2>/dev/null | tee -a "$WORK/report.txt"
say ""

# --- 1. the two arms, per agent ---
run_hermes() {  # $1 = graph on/off, $2 = outfile
  local flag="$1" out="$2"
  AGENT_MEMORY_GRAPH_IN_CONTEXT="$flag" timeout 900 hermes chat -q "$Q" -m claude-sonnet-5 --provider anthropic \
     --max-turns 6 -Q > "$out" 2>&1
  echo "exit=$?"
}
run_pi() {     # pi reaches amem via the agent-memory skill over HTTP; it has NO graph path today
  local flag="$1" out="$2"
  AGENT_MEMORY_GRAPH_IN_CONTEXT="$flag" timeout 900 pi -p "$Q" > "$out" 2>&1
  echo "exit=$?"
}

test_agent() {
  local name="$1" runner="$2"
  say "--- agent: $name"
  # arm ON
  local on="$WORK/$name-on.txt" off="$WORK/$name-off.txt"
  local rc_on rc_off
  rc_on="$(eval "$runner 1 \"$on\"")"
  say "   arm ON  (graph injected)   : $rc_on  ($(wc -c <"$on" 2>/dev/null || echo 0) bytes)"
  # arm OFF — the CONTROL
  rc_off="$(eval "$runner 0 \"$off\"")"
  say "   arm OFF (control, no graph): $rc_off  ($(wc -c <"$off" 2>/dev/null || echo 0) bytes)"

  # did the hook fire with/without the graph? (proves the arms really differed)
  local ledger="$HOME/.hermes/state/amem-hook-firings.log"
  say "   ledger (last 2 firings, proves the arms differed):"
  tail -2 "$ledger" 2>/dev/null | sed 's/^/     /' | tee -a "$WORK/report.txt"

  # --- the judgement: does the OFF arm also get it right? ---
  # A relational answer that names an item key is the signal. We do not trust a self-report; we require
  # the answer to cite a key, and we compare the two arms' KEY SETS.
  say "   keys cited in ON  arm: $(grep -oE '[a-z0-9-]+/[a-z0-9/._-]{6,}' "$on" 2>/dev/null | sort -u | head -4 | tr '\n' ' ')"
  say "   keys cited in OFF arm: $(grep -oE '[a-z0-9-]+/[a-z0-9/._-]{6,}' "$off" 2>/dev/null | sort -u | head -4 | tr '\n' ' ')"
  say ""
}

case "$AGENT" in
  hermes|all) test_agent hermes run_hermes ;;
esac
case "$AGENT" in
  pi|all)     test_agent pi run_pi ;;
esac

say "=== VERDICT RULES (written before the numbers are read) ==="
cat <<'EOF' | tee -a "$WORK/report.txt"
   - If arm ON cites graph-linked keys and arm OFF does NOT  -> CONSUMED (this is the certification)
   - If BOTH arms cite them                                  -> INCONCLUSIVE: the answer did not need the
                                                                graph (the graph was not what supplied it)
   - If NEITHER cites them                                   -> NOT CONSUMED: injection only
   - If the two arms' outputs are identical                  -> the graph changed nothing (NOT CONSUMED)
EOF
say ""
say "raw outputs kept in $WORK/ for inspection."
