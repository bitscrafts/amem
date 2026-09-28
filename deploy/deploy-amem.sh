#!/usr/bin/env bash
# Deploy script. The C65 mistake was using `-p agent-memory-server` without
# `--bin amem`, which installs a STALE same-named artifact.
#
# RULE: the binary name != the package name. Always pass `--bin amem` or the
# explicit path target/release/amem, and ALWAYS confirm through the running
# service's /v1/health — never through the file that was uploaded.
set -euo pipefail
HOST="mvcorrea@10.10.10.217"
cd /projects/amem
export PATH="/usr/local/cargo/bin:$PATH"

[ "$(git status --porcelain | wc -l)" -eq 0 ] || { echo "!! dirty tree; commit first"; exit 1; }
SHA=$(git rev-parse --short HEAD)
echo "=== deploying $SHA ==="

echo "--- 1. build the RIGHT target (--bin amem) ---"
# Named and explicit, not "whatever the default is" — production runs
# entity-graph,llm (docs/ops/DEPLOY-ENTITY-GRAPH-LANE-2026-09-27.md); a
# default-features build silently omits both (spec-16 / register C117).
FEATURES="${FEATURES:-entity-graph,llm}"
cargo build --release -p agent-memory-server --bin amem --features "$FEATURES" 2>&1 | grep -E "^error" -A4 | head -8 || true
BIN=target/release/amem
[ -x "$BIN" ] || { echo "!! $BIN does not exist"; exit 1; }
LOCAL=$(sha256sum "$BIN" | cut -c1-16)
echo "  bin: $BIN  sha=$LOCAL  ($(stat -c%y "$BIN" | cut -d. -f1))"

echo "--- 2. upload ---"
TS=$(date -u +%Y%m%dT%H%M%SZ)
scp -o ConnectTimeout=30 "$BIN" "$HOST:/tmp/amem-deploy-$SHA" >/dev/null
REMOTE=$(ssh -o ConnectTimeout=30 "$HOST" "sha256sum /tmp/amem-deploy-$SHA | cut -c1-16")
[ "$LOCAL" = "$REMOTE" ] || { echo "!! SHA MISMATCH"; exit 1; }
echo "  sha matches ($LOCAL)"

echo "--- 3. swap ---"
ssh -o ConnectTimeout=30 "$HOST" "
set -e
LIVE=~/.local/bin/amem
mv \"\$LIVE\" \"\$LIVE.rollback-$SHA-$TS\"
echo '  rollback: amem.rollback-$SHA-$TS'
install -m 755 /tmp/amem-deploy-$SHA \"\$LIVE\"
systemctl --user restart amem.service
"

echo "--- 4. VERIFY THROUGH THE SERVICE (not through the uploaded file) ---"
ssh -o ConnectTimeout=30 "$HOST" "
for i in \$(seq 1 15); do
  H=\$(curl -s -m 5 http://127.0.0.1:7420/v1/health 2>/dev/null)
  if echo \"\$H\" | grep -q build_id; then
    echo \"\$H\" | python3 -c \"
import json,sys
d=json.load(sys.stdin)
b=d['build']['build_id']
print('  serving:', b, '| dirty:', d['build']['git_dirty'], '| items:', d['store']['live_items'])
import sys as s
if '$SHA' not in b: print('  !! build_id DOES NOT contain $SHA — wrong binary!'); s.exit(1)
print('  OK: the service reports the expected build')
\"
    exit 0
  fi
  sleep 2
done
echo \"  !! health has no build_id (short format = wrong binary): \$H\"; exit 1
"
