#!/usr/bin/env bash
# Deploy script CORRIGIDO. O erro do C65 foi usar `-p agent-memory-server` sem
# `--bin amem`, o que instala um artefato homonimo STALE.
#
# REGRA: o nome do binario != nome do package. Sempre `--bin amem` ou o caminho
# explicito target/release/amem, e SEMPRE confirmar pelo /v1/health do servico
# rodando (nao pelo arquivo que foi enviado).
set -euo pipefail
HOST="mvcorrea@10.10.10.217"
cd /projects/amem
export PATH="/usr/local/cargo/bin:$PATH"

[ "$(git status --porcelain | wc -l)" -eq 0 ] || { echo "!! tree suja; commit antes"; exit 1; }
SHA=$(git rev-parse --short HEAD)
echo "=== deploy de $SHA ==="

echo "--- 1. build do ALVO CERTO (--bin amem) ---"
cargo build --release -p agent-memory-server --bin amem 2>&1 | grep -E "^error" -A4 | head -8 || true
BIN=target/release/amem
[ -x "$BIN" ] || { echo "!! $BIN nao existe"; exit 1; }
LOCAL=$(sha256sum "$BIN" | cut -c1-16)
echo "  bin: $BIN  sha=$LOCAL  ($(stat -c%y "$BIN" | cut -d. -f1))"

echo "--- 2. enviar ---"
TS=$(date -u +%Y%m%dT%H%M%SZ)
scp -o ConnectTimeout=30 "$BIN" "$HOST:/tmp/amem-deploy-$SHA" >/dev/null
REMOTE=$(ssh -o ConnectTimeout=30 "$HOST" "sha256sum /tmp/amem-deploy-$SHA | cut -c1-16")
[ "$LOCAL" = "$REMOTE" ] || { echo "!! SHA MISMATCH"; exit 1; }
echo "  sha confere ($LOCAL)"

echo "--- 3. swap ---"
ssh -o ConnectTimeout=30 "$HOST" "
set -e
LIVE=~/.local/bin/amem
mv \"\$LIVE\" \"\$LIVE.rollback-$SHA-$TS\"
echo '  rollback: amem.rollback-$SHA-$TS'
install -m 755 /tmp/amem-deploy-$SHA \"\$LIVE\"
systemctl --user restart amem.service
"

echo "--- 4. VERIFICAR PELO SERVICO (nao pelo arquivo) ---"
ssh -o ConnectTimeout=30 "$HOST" "
for i in \$(seq 1 15); do
  H=\$(curl -s -m 5 http://127.0.0.1:7420/v1/health 2>/dev/null)
  if echo \"\$H\" | grep -q build_id; then
    echo \"\$H\" | python3 -c \"
import json,sys
d=json.load(sys.stdin)
b=d['build']['build_id']
print('  servindo:', b, '| dirty:', d['build']['git_dirty'], '| items:', d['store']['live_items'])
import sys as s
if '$SHA' not in b: print('  !! build_id NAO contem $SHA — binario errado!'); s.exit(1)
print('  OK: o servico reporta o build esperado')
\"
    exit 0
  fi
  sleep 2
done
echo \"  !! health sem build_id (formato curto = binario errado): \$H\"; exit 1
"
