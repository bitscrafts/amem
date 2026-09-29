#!/usr/bin/env bash
# verify-mcp-graph-tool.sh — does the graph_lane tool EXIST on the MCP surface, and does it WORK?
# The whole point of this change: an agent must be able to ASK for graph items. So this drives the
# real MCP endpoint (JSON-RPC over the streamable HTTP transport), not a unit test of the handler.
set -uo pipefail
BIN=/projects/amem/target/release/amem
W=/tmp/mcp-graph-$$; PORT=17441
mkdir -p "$W"; cp -r /projects/_tmp/c48-corpus "$W/store" 2>/dev/null || { echo "no store copy"; exit 1; }

echo "== MCP graph tool verification  $(date -u +%Y%m%dT%H%M%SZ)"
AGENT_MEMORY_BIND_ADDR=127.0.0.1 AGENT_MEMORY_BIND_PORT=$PORT AGENT_MEMORY_ENTITY_GRAPH=true \
  "$BIN" --data-dir "$W/store" > "$W/server.log" 2>&1 &
PID=$!
for i in $(seq 1 45); do curl -s -m 2 "http://127.0.0.1:$PORT/v1/health" >/dev/null 2>&1 && break; sleep 2; done
echo "   serving: $(curl -s -m 5 "http://127.0.0.1:$PORT/v1/health" | python3 -c 'import json,sys;print(json.load(sys.stdin)["build"]["build_id"])' 2>/dev/null)"

mcp(){ # $1 = json body ; $2 = session id (optional)
  if [ -n "${2:-}" ]; then
    curl -s -m 25 "http://127.0.0.1:$PORT/mcp" -H 'Content-Type: application/json' \
      -H 'Accept: application/json, text/event-stream' -H "mcp-session-id: $2" --data "$1"
  else
    curl -s -m 25 -D "$W/hdr.txt" "http://127.0.0.1:$PORT/mcp" -H 'Content-Type: application/json' \
      -H 'Accept: application/json, text/event-stream' --data "$1"
  fi
}
INIT='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"verify","version":"1"}}}'
mcp "$INIT" > "$W/init.txt"
SID="$(grep -i '^mcp-session-id:' "$W/hdr.txt" 2>/dev/null | tr -d '\r' | awk '{print $2}')"
echo "   session: ${SID:-<none>}"
echo

echo "-- 1. the tool LIST: is graph_lane advertised to clients?"
mcp '{"jsonrpc":"2.0","method":"notifications/initialized"}' "$SID" >/dev/null 2>&1
OUT="$(mcp '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}' "$SID")"
TOOLS="$(printf '%s' "$OUT" | grep -oE '"name":"[a-z_]+"' | sed 's/"name":"//;s/"//' | sort -u)"
echo "   tools advertised: $(printf '%s' "$TOOLS" | tr '\n' ' ')"
if printf '%s' "$TOOLS" | grep -qx "graph_lane"; then
  echo "   ==> graph_lane IS on the MCP surface (an agent can now ASK for the graph)"
else
  echo "   ==> graph_lane MISSING from the tool list"
fi
echo

echo "-- 2. CALL it: does it return graph-selected ITEMS?"
CALL='{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"graph_lane","arguments":{"query":"concept graph derived view edges","k":3}}}'
R="$(mcp "$CALL" "$SID")"
printf '%s' "$R" | python3 -c "
import json,sys,re
raw=sys.stdin.read()
m=re.search(r'\{.*\}', raw, re.S)
d=json.loads(m.group(0)) if m else {}
res=d.get('result') or {}
txt=''
for c in (res.get('content') or []):
    if c.get('type')=='text': txt=c.get('text') or ''
try:
    p=json.loads(txt); items=p.get('items') or []
    print(f'   lane={p.get(\"lane\")}  items={len(items)}')
    for it in items[:3]:
        print('     -', (it.get('key') or '?')[:58], '| via', (it.get('matched_entities') or ['?'])[:2])
    print('   ==> '+('AGENT-INITIATED GRAPH RETRIEVAL WORKS' if items else 'lane returned no items'))
except Exception as e:
    print('   raw:', txt[:200])
" 2>/dev/null || echo "   call failed: $(printf '%s' "$R" | head -c 200)"

echo
echo "-- 3. exclude_keys: a caller that already has keys gets only the increment"
CALL2='{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"graph_lane","arguments":{"query":"concept graph derived view edges","k":3,"exclude_keys":"synthesis/workspace/d1/concept_graph,amem/ops/spec-05-complete-86x-fewer-edges-2026-09-22"}}}'
mcp "$CALL2" "$SID" | python3 -c "
import json,sys,re
m=re.search(r'\{.*\}', sys.stdin.read(), re.S); d=json.loads(m.group(0)) if m else {}
for c in ((d.get('result') or {}).get('content') or []):
    if c.get('type')=='text':
        try:
            p=json.loads(c['text']); ks=[i.get('key') for i in (p.get('items') or [])]
            print(f'   items={len(ks)} keys={ks[:3]}')
            print('   excluded keys absent:', not any(k.startswith('synthesis/workspace/d1/') or k=='amem/ops/spec-05-complete-86x-fewer-edges-2026-09-22' for k in ks))
        except Exception: pass
" 2>/dev/null

kill $PID 2>/dev/null; wait $PID 2>/dev/null
echo; echo "   (server stopped; evidence $W/server.log)"
