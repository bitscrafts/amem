#!/usr/bin/env bash
# control-arms-differ.sh — APPARATUS CONTROL.
# Before spending a real agent session: prove the two arms of the consumption test actually differ.
# If AGENT_MEMORY_GRAPH_IN_CONTEXT=1 vs 0 produce the SAME delivered context, the certification test
# would be vacuous (both arms identical -> any "difference" conclusion is baseless).
set -uo pipefail
HOOK="$HOME/.hermes/hooks/agent-memory-pre.sh"
Q="certify which memory item links the concept-graph findings to the consolidation work"
payload(){ jq -n --arg m "$1" '{hook_event_name:"pre_llm_call", extra:{user_message:$m, task_id:"arm-control", turn_id:"t1", is_first_turn:"true"}}'; }

echo "== apparatus control: do the two arms deliver DIFFERENT context?"
echo "   hook: $HOOK  ($(wc -c <"$HOOK") bytes)"

for flag in 1 0; do
  out="$(payload "$Q" | AGENT_MEMORY_GRAPH_IN_CONTEXT="$flag" bash "$HOOK" 2>/dev/null)"
  # the hook returns {"context": "..."} on stdout
  ctx="$(printf '%s' "$out" | python3 -c 'import json,sys
try:
    d=json.load(sys.stdin); print(d.get("context") or "")
except Exception: print("")' 2>/dev/null)"
  has_graph="no"; printf '%s' "$ctx" | grep -qE "entity-graph context|graph lane" && has_graph="yes"
  echo "   flag=$flag  context_bytes=$(printf '%s' "$ctx" | wc -c)  graph_block=$has_graph"
  printf '%s' "$ctx" > "/tmp/arm-$flag.ctx"
done

echo
A=$(cat /tmp/arm-1.ctx); B=$(cat /tmp/arm-0.ctx)
if [ "$A" = "$B" ]; then
  echo "   VERDICT: ARMS IDENTICAL — the test would be VACUOUS, do not run agents."
  echo "            (the hook is not honouring AGENT_MEMORY_GRAPH_IN_CONTEXT, or the query matches nothing)"
  exit 1
else
  echo "   VERDICT: ARMS DIFFER — the apparatus is sound."
  echo "            ON  : $(printf '%s' "$A" | wc -c) bytes, graph block present: $(printf '%s' "$A" | grep -cE 'entity-graph context|graph lane')"
  echo "            OFF : $(printf '%s' "$B" | wc -c) bytes, graph block present: $(printf '%s' "$B" | grep -cE 'entity-graph context|graph lane')"
  echo "            delta: $(( $(printf '%s' "$A" | wc -c) - $(printf '%s' "$B" | wc -c) )) bytes — that delta is what the test measures"
fi
