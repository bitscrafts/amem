#!/usr/bin/env bash
# 25-certify-by-fact.sh — the DEFINITIVE consumption test: TOKEN-BASED, not key-citation.
#
# Why this instrument and not the earlier one: "did the arm cite key X" is a weak signal — a model may
# cite or omit a key it holds (that error nearly flipped a verdict twice). A distinctive TOKEN (a commit
# hash, a count) cannot be produced unless the model actually SAW it. So:
#
#   1. PREFLIGHT: run both arms' contexts through the real hook. Assert the token is
#      (a) PRESENT in the ON context, and (b) ABSENT from the OFF context.
#      If (a) or (b) fails, the question cannot discriminate -> stop, spend nothing.
#   2. Run the two arms (same question+model, only AGENT_MEMORY_GRAPH_IN_CONTEXT differs).
#   3. VERDICT: ON produces the token and OFF does not -> CONSUMED. Both -> the model knew it anyway
#      (INCONCLUSIVE). Neither -> not consumed.
#
# The token is chosen from a LANE-ONLY item that the base search does NOT return, i.e. content whose only
# route to the model is the graph. That is exactly what "the graph facilitates the work" means.
#
# Usage: 25-certify-by-fact.sh "<question>" "<token-regex>"
set -uo pipefail
REPO=/projects/amem
HOOK="$HOME/.hermes/hooks/agent-memory-pre.sh"
Q="${1:?usage: 25-certify-by-fact.sh \"<question>\" \"<token-regex>\"}"
TOKEN="${2:?usage: 25-certify-by-fact.sh \"<question>\" \"<token-regex>\"}"
WORK=/projects/_tmp/fact-cert-$(date -u +%Y%m%dT%H%M%SZ); mkdir -p "$WORK"
say(){ printf '%s\n' "$*" | tee -a "$WORK/report.txt"; }

say "== consumption certification BY FACT  $(date -u +%Y%m%dT%H%M%SZ)"
say "   question: $Q"
say "   token   : $TOKEN   (must be unproducible unless the model saw it)"
say ""

# ---------- 1. PREFLIGHT on the delivered contexts (the live path) ----------
say "--- 1. preflight: is the token reachable ONLY with the graph?"
deliver(){ jq -n --arg m "$Q" '{hook_event_name:"pre_llm_call", extra:{user_message:$m,task_id:"factcert",turn_id:"t1",is_first_turn:"true"}}' \
  | AGENT_MEMORY_GRAPH_IN_CONTEXT="$1" bash "$HOOK" 2>/dev/null \
  | python3 -c 'import json,sys
try: print(json.load(sys.stdin).get("context") or "")
except Exception: print("")'; }
deliver 1 > "$WORK/on.ctx"; deliver 0 > "$WORK/off.ctx"
on_hit=$(grep -cE "$TOKEN" "$WORK/on.ctx" || true)
off_hit=$(grep -cE "$TOKEN" "$WORK/off.ctx" || true)
say "   ON  context: $(wc -c <"$WORK/on.ctx") bytes, token matches=$on_hit"
say "   OFF context: $(wc -c <"$WORK/off.ctx") bytes, token matches=$off_hit"
if [ "${on_hit:-0}" = "0" ]; then
  say "   ==> PREFLIGHT FAIL: the token is not in the ON context — pick another token/question."
  say "       (spent nothing)"; exit 3
fi
if [ "${off_hit:-0}" != "0" ]; then
  say "   ==> PREFLIGHT FAIL: the token is ALSO in the OFF context (the items carry it) —"
  say "       the question cannot discriminate. Pick a token that lives ONLY in a lane-only item."
  say "       (spent nothing)"; exit 3
fi
say "   ==> PREFLIGHT PASS: token reachable ONLY with the graph. The test can discriminate."
say ""

# ---------- 2. the two arms ----------
run_arm(){ # $1 flag, $2 outfile
  AGENT_MEMORY_GRAPH_IN_CONTEXT="$1" timeout 900 hermes chat -q "$Q" -m claude-sonnet-5 --provider anthropic \
    --max-turns 6 -Q > "$2" 2>&1; echo $?
}
say "--- 2. the two arms (same model, only the graph flag differs)"
say "   ON  arm exit=$(run_arm 1 "$WORK/on.txt")   ($(wc -c <"$WORK/on.txt") bytes)"
say "   OFF arm exit=$(run_arm 0 "$WORK/off.txt")  ($(wc -c <"$WORK/off.txt") bytes)"
say ""

# ---------- 3. verdict ----------
say "--- 3. verdict (token production, not key citation)"
on_prod=$(grep -cE "$TOKEN" "$WORK/on.txt" || true);  on_prod=${on_prod:-0}
off_prod=$(grep -cE "$TOKEN" "$WORK/off.txt" || true); off_prod=${off_prod:-0}
say "   token produced by ON  arm: $on_prod"
say "   token produced by OFF arm: $off_prod"
say ""
if [ "$on_prod" -gt 0 ] && [ "$off_prod" -eq 0 ]; then
  say "   ==> CONSUMED: the ON arm produced a fact only the graph block carried."
  rc=0
elif [ "$on_prod" -gt 0 ] && [ "$off_prod" -gt 0 ]; then
  say "   ==> INCONCLUSIVE: both arms produced it — the model did not need the graph for this."
  rc=1
else
  say "   ==> NOT CONSUMED: neither arm produced it (the graph was injected but not used)."
  rc=1
fi
say ""
say "raw: $WORK/{on,off}.{ctx,txt}  report: $WORK/report.txt"
exit $rc
