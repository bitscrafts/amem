#!/usr/bin/env bash
# verify-graph-lane-in-production.sh — is the MCP graph_lane tool live on the DEPLOYED service?
# Drives the MCP transport (/mcp, same listener as /v1/*) against production, read-only.
set -uo pipefail
URL="http://10.10.10.217:7420/mcp"   # ONE listener: /v1/* and /mcp share the port
H=(-H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream')

echo "== production MCP surface  $(date -u +%Y%m%dT%H%M%SZ)"
echo "   health: $(curl -s -m 10 http://10.10.10.217:7420/v1/health | python3 -c 'import json,sys;b=json.load(sys.stdin)["build"];print(b["build_id"],"dirty="+str(b["git_dirty"]))' 2>/dev/null)"
echo

INIT='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"verify","version":"1"}}}'
HDR="$(mktemp)"; curl -s -m 25 -D "$HDR" "$URL" "${H[@]}" --data "$INIT" >/dev/null
SID="$(grep -i '^mcp-session-id:' "$HDR" | tr -d '\r' | awk '{print $2}')"
echo "   session: ${SID:-<none>}"
curl -s -m 15 "$URL" "${H[@]}" ${SID:+-H "mcp-session-id: $SID"} \
  --data '{"jsonrpc":"2.0","method":"notifications/initialized"}' >/dev/null 2>&1

echo
echo "-- 1. the tool list an agent would see"
LIST="$(curl -s -m 25 "$URL" "${H[@]}" ${SID:+-H "mcp-session-id: $SID"} --data '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}')"
printf '%s' "$LIST" | grep -oE '"name":"[a-z_]+"' | sed 's/"name":"//;s/"//' | sort -u | sed 's/^/     /'
if printf '%s' "$LIST" | grep -q '"graph_lane"'; then
  echo "   ==> graph_lane IS LIVE: an agent connected to production can ask the graph"
else
  echo "   ==> graph_lane NOT advertised"
fi

echo
echo "-- 2. an agent-initiated call against the LIVE store (read-only)"
CALL='{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"graph_lane","arguments":{"query":"concept graph derived view edges","k":3}}}'
curl -s -m 30 "$URL" "${H[@]}" ${SID:+-H "mcp-session-id: $SID"} --data "$CALL" | python3 -c "
import json,sys,re
raw=sys.stdin.read(); m=re.search(r'\{.*\}', raw, re.S)
d=json.loads(m.group(0)) if m else {}
for c in ((d.get('result') or {}).get('content') or []):
    if c.get('type')=='text':
        try:
            p=json.loads(c['text']); items=p.get('items') or []
            print(f'     lane={p.get(\"lane\")} items={len(items)}')
            for i in items[:3]: print('       -', (i.get('key') or '?')[:56], '| via', (i.get('matched_entities') or ['?'])[:2])
        except Exception as e: print('     raw:', c.get('text','')[:180])
" 2>/dev/null
echo
echo "   (read-only: this only calls the retrieval lane)"
