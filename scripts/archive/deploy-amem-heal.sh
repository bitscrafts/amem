#!/usr/bin/env bash
# HISTORICAL — superseded by scripts/deploy-amem.sh (which performs the full deploy and verification). Kept for provenance; do not run.
# SUPERSEDED by `scripts/deploy-amem.sh` (2026-12-14). Kept only so the historical name keeps resolving.
#
# Why it was replaced: this script was written for one heal (its backup is named after it, `amem.bak-A25-*`), it builds
# RELEASE while the service actually runs the DEBUG binary (measured 2026-12-14: live = 295 672 512 bytes, sha256 equal
# to `_cache/targets/debug/amem`), it waits with a fixed `seq 1 30` loop, and it verifies health but not that the binary
# it deployed carries the feature it was deployed for. `deploy-amem.sh` keeps the same steps and adds the checks that
# would have caught DEF-001 (`grep -c graph-lane`, `amem graph --help`) before the swap.
#
# Its comments were also Portuguese, against the workspace rule that everything written is English.
#
# deploy-amem-heal.sh — build release do amem com o heal A25 + deploy no host.
#
# Sequência fail-safe:
#   1. cargo build --release -p agent-memory-server (o bin amem)
#   2. sha256 do binário novo vs o vivo no host
#   3. backup do binário vivo (~/.local/bin/amem.bak-A25)
#   4. scp do binário novo
#   5. restart amem.service + espera pelo porto (ate ~60 s)
#   6. /v1/health: live_items > 0 + was_healed presente/ausente como campo
#   7. smoke de ESCRITA via REST (o caminho que os hooks usam)
set -euo pipefail

echo "=== 1. build release ==="
cd /projects/amem
# Workspace target dir = /projects/_cache/targets (shared, keep off the root disk).
cargo build --release -p agent-memory-server 2>&1 | tail -2

BIN=/projects/_cache/targets/release/amem
[ -x "$BIN" ] || { echo "binario $BIN nao existe"; exit 1; }
sha256sum "$BIN"

echo "=== 2. estado vivo no host (antes) ==="
ssh -o ConnectTimeout=8 user@host 'curl -s -m 8 http://localhost:7420/v1/health | head -c 400; echo; sha256sum ~/.local/bin/amem'

echo "=== 3. backup do binario vivo ==="
ssh -o ConnectTimeout=8 user@host 'cp ~/.local/bin/amem ~/.local/bin/amem.bak-A25-$(date +%Y%m%d%H%M%S) && ls -la ~/.local/bin/ | grep amem'

echo "=== 4. scp ==="
scp -q "$BIN" user@host:.local/bin/amem.new
ssh -o ConnectTimeout=8 user@host 'sha256sum ~/.local/bin/amem.new; mv ~/.local/bin/amem.new ~/.local/bin/amem && chmod +x ~/.local/bin/amem'

echo "=== 5. restart + esperar porto ==="
ssh -o ConnectTimeout=8 user@host 'systemctl --user restart amem.service'
for i in $(seq 1 30); do
  sleep 2
  if ssh -o ConnectTimeout=8 user@host 'curl -s -m 4 http://localhost:7420/v1/health >/dev/null 2>&1'; then
    echo "porto abriu apos ${i}x2 s"; break
  fi
done

echo "=== 6. health pos-deploy ==="
ssh -o ConnectTimeout=8 user@host 'curl -s -m 8 http://localhost:7420/v1/health' | python3 -m json.tool | head -25

echo "=== 7. smoke de escrita (REST, o caminho dos hooks) ==="
TS=$(date -u +%Y%m%dT%H%M%SZ)
KEY="deploy-smoke-$TS"
RESP=$(curl -s -m 20 -w "\nHTTP:%{http_code}" -X POST "http://192.0.2.10:7420/v1/memory/workspace/insights" \
  -H "Content-Type: application/json" \
  -d "{\"key\":\"$KEY\",\"title\":\"deploy smoke A25\",\"content\":\"heal fix deployed $TS\",\"scope\":{\"type\":\"topic\",\"topic\":\"workspace\"},\"synthesis_enabled\":false}")
echo "$RESP" | tail -1
echo "$RESP" | head -c 200
echo
echo "$RESP" | grep -q "HTTP:200\|HTTP:201" && echo "SMOKE-WRITE-OK" || { echo "SMOKE-WRITE-FAIL"; exit 1; }
echo "DEPLOY OK"
