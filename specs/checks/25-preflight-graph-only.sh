#!/usr/bin/env bash
# preflight-graph-only.sh — PRE-AGENT GATE for the consumption certification.
# The certification is only meaningful if the ON arm receives content the OFF arm cannot have.
# This asserts that, at the context level, BEFORE spending an agent session on it.
#
# Why: the previous certification run returned INCONCLUSIVE because the graph block duplicated the
# injected items (graph-only key set was empty). If that is still true, running agents proves nothing.
set -uo pipefail
HOOK="$HOME/.hermes/hooks/agent-memory-pre.sh"
URL="http://10.10.10.217:7420"
Q="${1:-certify which memory item links the concept graph findings to the consolidation work}"
ctx(){ jq -n --arg m "$Q" '{hook_event_name:"pre_llm_call", extra:{user_message:$m, task_id:"preflight", turn_id:"t1", is_first_turn:"true"}}' \
       | AGENT_MEMORY_GRAPH_IN_CONTEXT="$1" bash "$HOOK" 2>/dev/null \
       | python3 -c 'import json,sys
try: print(json.load(sys.stdin).get("context") or "")
except Exception: print("")'; }

ON="$(ctx 1)"; OFF="$(ctx 0)"
# keys that appear ONLY in the ON arm's context (the graph's contribution)
python3 - "$ON" "$OFF" <<'PY'
import re, sys
on, off = sys.argv[1], sys.argv[2]
pat = re.compile(r'[A-Za-z0-9][A-Za-z0-9._-]{2,}/[A-Za-z0-9._/-]{6,}')
on_keys, off_keys = set(pat.findall(on)), set(pat.findall(off))
only = {k for k in (on_keys - off_keys) if not k.startswith(("/v1/", "http"))}
print(f"  ON  context keys: {len(on_keys)}")
print(f"  OFF context keys: {len(off_keys)}")
print(f"  GRAPH-ONLY keys (reachable ONLY with the block): {len(only)}")
for k in sorted(only)[:6]:
    print("     -", k[:88])
print()
if only:
    print("  ==> PREFLIGHT PASS: the ON arm receives content the OFF arm cannot have.")
    print("      The two-arm agent test can now discriminate — run it.")
else:
    print("  ==> PREFLIGHT FAIL: the block adds NO key the items lack.")
    print("      Running agents would be vacuous (as the first certification attempt was).")
PY
